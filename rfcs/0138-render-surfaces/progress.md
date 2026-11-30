# RFC 0138 的進度：compositor 的 render surface 和 Viz 的多個 render pass

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-29。Linux（Fedora 45，x86_64，AMD Radeon 890M，Vulkan）。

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
| `CompositorFrame::check`：render pass 的 quad 只畫排在它的 pass 之前的 pass（不是之後的、不是自己、不是沒有的），可以畫好幾次；pass 的 id 不重複（root 也是） | `cargo test -p protocol --lib -- viz::tests::a_quad_draws_a_pass_drawn_before_its_own` |
| pass 的範圍是 `output_rect` 蓋到的整數像素、最多是 texture 的上限，沒有面積或不是有限的數的不畫；它的 texture 每邊取到 64 的倍數、最多是上限 | `cargo test -p viz --lib -- wgpu_renderer::tests::a_pass` |
| 畫出來的：pass 畫進自己的 texture，畫它的 quad 照矩陣放、1:1 取最近點、pass 沒畫的地方是透明的；畫它的 quad 帶 opacity 時整個 pass 一起淡（重疊的地方不會比較深）；pass 從自己的原點畫起（quad、clip、圓角都是）；pass 畫 pass；pass 自己的圓角和畫它的 quad 的圓角都裁得到；轉過的 pass 雙線性取樣、邊反鋸齒；放大的 pass 雙線性取樣；沒有 pass 的 frame 是背景色；畫沒有的、沒有面積的 pass 什麼都不畫，id 重複的 pass 只畫第一個；pass 的 texture 跨 frame 留著、夠大就重用、frame 沒有它就放掉 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::a_pass wgpu_renderer::drawing_tests::passes wgpu_renderer::drawing_tests::a_frame_without`（GPU；`MACHOPO_GPU_ADAPTER=cpu` 時 CPU 的 adapter） |
| `gfx::RRectF::contains_rect`：矩形的四個角都在圓角矩形裡（邊上算），NaN 不算 | `cargo test -p gfx --lib -- a_rounded_rect_contains_a_rect` |
| aggregator：子 surface 的 root 以外的 pass 照樣是 pass、在 root 之前，id 照 client 和它自己的 id 換成 Viz 的、跨 frame 不變，client 的 frame 沒有它了就忘掉；畫它的 quad 指到新的 id，沒有的不畫；同一個 surface 嵌兩次只複製一次 | `cargo test -p viz --lib -- surface_aggregator::tests::a_surfaces_passes surface_aggregator::tests::a_surface_embedded_twice` |
| aggregator：嵌入時半透明、轉過、兩個圓角疊不起來的 surface 成為自己的 pass（背景色在裡面），畫它的 quad 帶嵌入的矩陣、clip、圓角、opacity 和 layer rect；圓角在嵌入的圓角裡的、縮放的照舊合併（圓角跟著縮放） | `cargo test -p viz --lib -- surface_aggregator::tests::a_surface_faded surface_aggregator::tests::a_surface_under_two surface_aggregator::tests::a_surface_turned surface_aggregator::tests::an_embedded_surface` |
| 每個 client 的 root 以外的 pass 最多是它的 root 的 8 倍面積（剛好用完的算），超過的不複製、畫它的 quad 什麼都不畫；不合併時建的 pass 算嵌入它的 client 的 | `cargo test -p viz --lib -- surface_aggregator::tests::a_clients_passes_cover` |
| 畫出來的：分頁的圓角裁得到分頁裡有自己的圓角、碰到分頁的角的 layer | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::a_tabs_rounded_corners`（GPU） |
| 在視窗裡：側邊欄的版面下，分頁的卡片的圓角蓋過填滿它的、有圓角的捲動容器 | `python3 scripts/test.py scenarios card-corners --window`，看 `card-corners` 的截圖 |
| compositor 的 render surface：opacity 控制兩個 layer 時有（它們的 quad 在自己的 pass、不淡，root 的一個 quad 淡著畫它，1:1）；控制一個 layer 或一個 render surface 時沒有（opacity 乘進那個的 quad）；opacity 0 的和它裡面的不畫、不 raster；並排的和巢狀的各一個 pass、在畫它的 pass 之前 | `cargo test -p compositor --lib -- layer_tree_host_impl::tests::an_opacity layer_tree_host_impl::tests::an_effect_of_opacity_zero layer_tree_host_impl::tests::render_surfaces_side_by_side` |
| compositor 的 render surface 的 clip：layer 的 clip 畫到它的 effect 的 clip 為止，effect 的 clip 和外面的在畫它的 quad 上；跳出 effect 的 clip 的 layer 讓它再往外；合成的圓角在畫它的 quad 上、layer 只帶最內層的；合成的軸對齊的 clip 在 render surface 的空間裡是 scissor、畫它的 quad 轉著；和它的軸對齊、不和外面的對齊的 clip 裁掉畫它的 quad | `cargo test -p compositor --lib -- layer_tree_host_impl::tests::a_surfaces layer_tree_host_impl::tests::a_rounded_corner_effect layer_tree_host_impl::tests::a_clip_axis_alignment` |
| 只平移小數像素的 render surface 是 document 的像素移動整數的像素：裡面的和畫它的 quad 都在整數像素上；多個 pass 一起守 Viz 的 quad 的上限，先畫的 pass 留著、root 最底下的先丟 | `cargo test -p compositor --lib -- layer_tree_host_impl::tests::a_surface_only_moved layer_tree_host_impl::tests::a_frames_passes_keep` |
| paint 交出 effect：opacity 底下的 canvas 是 layer、在那個 opacity 裡（交給 compositor）；filter 底下的沒有自成 layer 的（fixed 盒子在它的 containing block 裡），filter 照舊畫進 layer；layer 不畫交出去的 effect，畫更內層的 | `cargo test -p paint --test it -- layerize::a_canvas_under_opacity layerize::nothing_under_a_filter layerize::a_layer_doesnt_paint` |
| paint 合成 effect：兩層圓角的外層一個 `RoundedCorner`；轉了不同角度的內層容器在外層 clip 的空間一個 `AxisAlignment`；轉過的 opacity 底下、只和 root 對齊的 clip，和轉過的 opacity 可能帶的、只和 layer 對齊的 clip，各一個 `AxisAlignment`（K3）；兩層圓角的 canvas | `cargo test -p paint --test it -- layerize::a_scroller_is_a_layer_under_rounded layerize::a_scroller_in_a_turned_one layerize::a_clip_under_an_opacity layerize::a_clip_over_an_opacity layerize::a_canvas_is_a_layer_under_rounded` |
| renderer 建 compositor 的 effect：opacity（兩個 layer 在裡面）、合成的圓角（它的 clip 是那個圓角）、合成的軸對齊（它的 clip 是那個 clip 的外面一層），每個 layer 在它最內層的 | `cargo test -p renderer --lib -- compositing::tests::the_effects_around` |
| 畫出來的：opacity 群組裡的 fixed 盒子重疊的地方只淡一次；opacity 底下捲過的捲動容器（背景和內容一起淡）；兩層圓角裡捲過的捲動容器；轉過、有圓角、捲過的捲動容器；opacity 底下的 canvas | `python3 scripts/test.py reftest effects/opacity-group-fixed.html effects/opacity-scroller.html effects/rounded-in-rounded-scroller.html transforms/scroller-turned-rounded.html effects/canvas-opacity.html` |
| main thread 忙的時候滾輪照樣捲 opacity 底下的、兩層圓角裡的、轉過又有圓角的容器，之後點到捲進來的連結 | `cargo test -p browser --test it -- a_container_layer_in_a_render_surface` |
| 在視窗裡：`about:demo` 轉過、有圓角、淡出的盒子，main thread 忙的時候照樣捲，之後點到捲進來的那一列 | `python3 scripts/test.py scenarios demo-turned`（`--window` 在真的視窗裡） |
| `CompositorFrame::check`：每個 pass 的 filter 最多 32 個（剛好 32 個的收），數都是有限的、blur 和陰影的 sigma 不是負的 | `cargo test -p protocol --lib -- viz::tests::a_passs_filters` |
| aggregator 複製 client 的 pass 時帶著它的 filter；為不合併的 surface 建的 pass 和 root 沒有 | `cargo test -p viz --lib -- surface_aggregator::tests::a_clients_pass_keeps_its_filters` |
| Viz 畫 filter 和 raster（vello_cpu）畫的一樣：blur（σ 1、3、8：不縮小、縮小一次、兩次）、color matrix（grayscale、會加上常數的 invert）、陰影（在原本的底下、只有陰影）、blur 之後的 color matrix；每個通道差 3 以內（GPU 上 1 以內） | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::a_blur_is wgpu_renderer::drawing_tests::a_color_matrix wgpu_renderer::drawing_tests::a_drop_shadow wgpu_renderer::drawing_tests::filters_go`（GPU；`MACHOPO_GPU_ADAPTER=cpu` 也跑） |
| texture 外面對 filter 是透明的：從外面移進來的陰影和 raster 一樣，邊上的 blur 不會把邊重複出去 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::what_is_past_a_textures_edges` |
| blur 的 sigma 最大 532（Skia 的 `kMaxSigma`）：更大的畫得和 532 一樣（不會一直縮小下去），Viz 和 raster 都是，兩邊的上限相同 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::a_blur_past_the_largest`、`cargo test -p raster --lib -- a_blur_past_the_largest` |
| filter 用的 texture 照大小留給下一個 frame，下一個 frame 沒用到的放掉；之前帶 filter、這個 frame 不帶的 pass 畫它自己畫的 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::filters_draw_into` |
| blur 的 kernel 換成雙線性取樣：中間一個、每兩個合成一個、剩一個的在它的 texel 上；quad 乘的是最後一個不是 color matrix 的之後的，最多 8 個 | `cargo test -p viz --lib -- filters::tests` |
| color matrix 照順序一個一個套、每個之後夾到 0 到 1（`brightness(2) brightness(0.5)` 五次是一半亮，不是原本的）：blur 前面的另外畫、blur 後面的十個（兩個另外畫、八個在 quad 裡）、十一個，都和 raster 一樣 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::color_matrices_are_drawn_in_order` |
| 只有 color matrix 的 pass 由畫它的 quad 乘，不另外用 texture；之後畫的、不是 pass 的 quad 不受影響 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests::a_passs_color_matrices` |
| paint：filter 底下的捲動容器是 layer、在 filter 裡（filter 交給 compositor，它的背景和內容兩個 layer）；canvas 也是；filter 底下的 sticky 盒子由 compositor 移動；filter 在捲動容器自己身上、chunk 全在它的 layer 裡時照樣交（opacity 照舊畫進去）；document 的 layer 留在第一個、不在 effect 裡；filter 的 render surface 一定有，對齊它的 clip 不必合成（opacity 的要） | `cargo test -p paint --test it -- layerize::a_scroller_under_a_filter layerize::a_canvas_under_an_effect layerize::the_compositor_moves_the_sticky layerize::a_filter_outside_its_layers_clip layerize::the_documents_layer_stays_first layerize::a_clip_on_a_filters_axes` |
| 交給 compositor 的 filter 改了，layer 不重新 raster（只比 layer 自己畫的 effect） | `cargo test -p paint --test it -- raster_invalidation::a_changed_filter_the_compositor_draws` |
| renderer 建的 compositor 的 effect 帶 filter、理由是 `Filter` | `cargo test -p renderer --lib -- compositing::tests::a_filter_around` |
| compositor：filter 一個 layer 也有 render surface，在 pass 的像素裡（2x 時 sigma 和位移兩倍，非等比縮放的空間各軸各自乘），pass 照它擴散的距離往外擴；換成 Viz 的數時個數、sigma、不是有限的數都守住；看得到的範圍、interest rect、tile 記憶體的順序和 damage 照它擴散的距離擴大；什麼都看不到的不建 pass，reach 大到無限的照樣畫 | `cargo test -p compositor --lib -- tests::a_filter tests::a_filters tests::a_layer_a_filter tests::what_a_filter_spreads tests::what_changed_under_a_filter` |
| 畫出來的：blur 底下捲過的捲動容器、灰階和陰影底下捲過的、縮放 1.5 倍又 blur 的、blur 和 sepia 底下的 canvas，和 raster 畫的一樣（Viz 和 raster 的 blur 差幾階） | `python3 scripts/test.py reftest effects/blur-scroller.html effects/shadow-scroller.html effects/canvas-filter.html transforms/scroller-scaled-blur.html` |
| main thread 忙的時候滾輪照樣捲 filter 底下的容器，之後點到捲進來的連結；捲 filter 底下的容器不重新 raster | `cargo test -p browser --test it -- a_container_layer_in_a_render_surface scrolling_a_container_layer_rasters_nothing_again` |
| 在視窗裡：`about:demo` 轉過的盒子多了陰影（Viz 畫），照樣捲、點得到 | `python3 scripts/test.py scenarios demo-turned`（`--window` 在真的視窗裡） |
| `gfx::Path` 記下加在空路徑上的矩形、橢圓、圓角矩形（radii 照 Skia 調整過的）；移動、縮放之後照樣是，轉、翻、壓扁之後不是；之後再加任何東西、加在別的東西之後、合併別的路徑都不是 | `cargo test -p gfx --lib -- a_rect_oval_or_rounded_rect_alone` |
| `clip-path` 剛好是一個 `inset() round`、`circle()`、`inset()` 時，clip node 是那個圓角矩形、不帶路徑（畫成 `ClipRRect`）；多邊形是路徑 | `cargo test -p paint --test it -- artifact::a_clip_path_of_a_rounded_rect_alone` |
| `clip-path` 的多邊形底下的捲動容器是 layer，它的每個 layer 在一個合成的 `ClipPath` 的 effect 裡；`circle()` 底下的沒有合成的 effect（最內層的圓角在 quad 上）；路徑的 render surface 一定有，對齊它的 clip 不必合成 | `cargo test -p paint --test it -- layerize::a_scroller_under_a_clip_path layerize::a_clip_on_a_filters_axes` |
| renderer：路徑的 effect 是 `ClipPath`、它的 clip 是那個路徑的 clip；mask layer 在它的最後、`DstIn`、在 clip 的空間、範圍是外框取到整數像素；再畫一樣的時沿用同一個 layer 和 display list；在 fixed 盒子裡時是 fixed 的 | `cargo test -p renderer --lib -- compositing::tests::a_path_clips_mask` |
| compositor：mask layer 的 quad 在 `ClipPath` 的 render surface 裡畫成 `DstIn`，透明的 tile 也畫；root 的 quad 都是 `SrcOver` | `cargo test -p compositor --lib -- tests::a_mask_layers` |
| compositor 判斷滾輪時照 clip 的路徑：外框裡、路徑外的是 viewport 的 | `cargo test -p compositor --lib -- a_wheel_picks_a_container_inside_a_path_clips_paths` |
| protocol：root pass 的 quad 不能是 `DstIn`；aggregator 複製 client 的 pass 時保留它的混合；Viz 的 `DstIn` 只留下 mask 蓋住的（不透明的全留、一半的留一半、透明的擦掉，沒蓋到的不動），root pass 的不畫 | `cargo test -p protocol --lib -- a_mask_is_in_a_pass`、`cargo test -p viz --lib -- surface_aggregator::tests::a_clients_pass_keeps_its_masks wgpu_renderer::drawing_tests::a_mask_keeps_only_what_it_covers`（GPU；`MACHOPO_GPU_ADAPTER=cpu` 也跑） |
| 畫出來的：`clip-path` 的多邊形底下捲過的捲動容器、`circle()` 底下的、多邊形底下的 canvas，和直接畫的一樣 | `python3 scripts/test.py reftest effects/clip-path-scroller.html effects/clip-path-circle-scroller.html effects/clip-path-canvas.html` |
| main thread 忙的時候滾輪照樣捲 `clip-path` 的多邊形底下的容器，之後點到捲進來的連結 | `cargo test -p browser --test it -- a_container_layer_in_a_render_surface` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1a 段（2026-11-29，Linux）

- **新的測試**：`protocol` 的 `a_quad_draws_a_pass_drawn_before_its_own`；`viz` 的 `wgpu_renderer::tests` 2 個（pass 的範圍、texture 的大小）、`wgpu_renderer::drawing_tests` 10 個（位置和清空、整個 pass 一起淡、pass 的原點、pass 畫 pass、兩個圓角、轉過的、放大的雙線性、沒有 pass 的 frame、畫不到的 pass、texture 的留著和放掉）。`protocol` 的測試原本好幾個 pass 都是 `RenderPassId(1)`，id 不能重複之後改成各自的 id（`pass_of`）。aggregator 照舊只取每個 frame 的 root pass，畫 pass 的 quad 先跳過（`debug` 的 log）；compositor 的一個測試的 `match` 加上 render pass 的 quad。
- **找到的問題**（實作時，在 commit 之前）：非 root 的 pass 的 texture 比它的範圍大（取到 64 的倍數），頂點換成 NDC 時原本用範圍的大小，wgpu 的 viewport 是整張 texture，內容被拉長；改成用 texture 的大小（`a_pass_is_drawn_where_the_quad_drawing_it_puts_it`、`passes_draw_passes` 抓到）。
- **mutation test**（`mutants-1a.toml`，18 個，全部抓到）：第一輪「沒有 pass 的 frame 不清輸出」沒抓到：aggregator 不產生、`check` 也拒收這種 frame，走不到，但原本的程式會清成背景色，照舊保留，補了 `a_frame_without_a_pass_is_its_background`。寫 spec 前也補了 `a_pass_scaled_is_sampled_bilinearly`：轉過的那個測試畫的是單色的 pass，「畫 pass 的 quad 一律取最近點」抓不到。抓到的：`check` 的三條（畫之後的、畫自己、id 重複）；pass 的範圍不取整數、無限大的有範圍；texture 取到 32 的倍數、太小的照樣留著、frame 沒有了照樣留著；id 重複的 pass 再畫一次；畫過的 pass 後面的 quad 找不到；沒有 pass 的 frame 不清；pass 一開始是不透明的黑；畫 pass 的 quad 從 texture 的角取樣、不淡、一律最近點；pass 的圓角、quad、clip 不從它的原點算。
- **跑過的**：`cargo test -p protocol -p viz -p compositor` 全過（`protocol` 21 + 13，`viz` 85，`compositor` 152）；`viz` 的 `drawing_tests` 也在 `MACHOPO_GPU_ADAPTER=cpu` 跑過（39）；`cargo clippy -p viz -p protocol -p compositor --all-targets -- -D warnings`；`sanity.py` 的 numerics、deps、spans、boundary、unsafe、tests、docs。
- **視窗**：改了 `WgpuRenderer` 畫 root 的那條路（視窗那一層）：`python3 scripts/test.py reftest`（156，0 個非預期的結果）、`python3 scripts/test.py scenarios`（100 次，0 失敗）、`python3 scripts/test.py scenarios --window`（Wayland，76 次，0 失敗；`pipe --window` 通過），看過 `rounded` 的截圖（圓角的捲動容器、Browser 的 UI 和以前一樣）。

### 第 1b 段（2026-11-29，Linux）

- **新的測試**：`gfx` 的 `a_rounded_rect_contains_a_rect_whose_corners_it_does`；`viz` 的 `surface_aggregator::tests` 7 個（子 surface 的 pass 和 id、半透明、兩個圓角、轉過、縮放的合併、上限、嵌兩次）、`wgpu_renderer::drawing_tests::a_tabs_rounded_corners_cut_a_rounded_layer_at_them`（經過 `Display`，aggregator 和 renderer 一起）；情境 `card-corners`（只有截圖給人看：情境沒有比較像素顏色的指令，這件事由上面的像素測試守著）。原本的 aggregator 測試都照舊通過（它們的嵌入都合乎合併的條件），測試的 `quads` 改成讀最後一個 pass（root）。
- **mutation test**（`mutants-1b.toml`，14 個）：第一輪 13 個抓到、1 個沒抓到：「剛好用完預算的 pass 不放」（`<=` 改成 `<`）：測試裡第三個 pass 是 1×1 的，弄壞之後第二個大的沒放、第三個放了，數目一樣；改成看放了哪幾個之後抓到。寫 spec 前也把上限的測試改緊（剛好用完 512 再加一個 1×1：原本三個 256 的，倍數改成 9 也只放得下兩個），補了縮放的嵌入（`quad` 自己的圓角跟著縮放，原本沒有測試碰到）。抓到的：圓角矩形只看外框；半透明、轉過、兩個圓角的合併；圓角沒跟著縮放；畫 pass 的 quad 找不到；倍數 9；不合併的 pass 算 surface 自己的；每個 frame 新的 id；id 不忘；嵌兩次複製兩次；不合併的 pass 沒有背景；畫它的 quad 沒有 layer rect。
- **跑過的**：`cargo test -p gfx -p viz` 全過（`viz` 93）；`cargo clippy -p viz --all-targets -- -D warnings`。
- **第 1 段做完時**：`cargo test --workspace --no-fail-fast` 5215 通過、0 失敗、1 忽略；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 的 numerics、docs、boundary、deps、tests、unsafe、spans。
- **第 1 段的驗收**：`python3 scripts/test.py reftest`（156，0 個非預期的結果）、`python3 scripts/test.py scenarios`（102 次，0 失敗）、`python3 scripts/test.py scenarios --window`（Wayland，77 次，0 失敗；`pipe --window` 通過）。看過 `card-corners` 的截圖：放大卡片左上角，圓弧約 7 個像素（卡片的 8 px，不是捲動容器自己的 2 px），角上的 (268, 8)、(269, 9) 是側邊欄的灰色。

### 第 2a 段（2026-11-29，Linux）

- **新的測試**：compositor 的 `layer_tree_host_impl::tests` 10 個（兩個 layer 上的 opacity、一個 layer 或一個 render surface 上的、opacity 0、clip、合成的圓角、合成的軸對齊、只平移小數像素的、並排和巢狀、和它的軸對齊的 clip 裁它的 quad、多個 pass 的上限）。`fit_to_limits` 改成照多個 pass，原本的測試包成一個 pass。原本的 152 個 compositor 測試照舊通過（沒有 effect 時一個 pass，畫出來和以前一樣）。
- **找到的問題**（實作時，在 commit 之前）：第 1a 段的 `a_pass_turned_is_drawn_with_smooth_edges` 用 `Transform::rotate(FRAC_PI_4)`，`rotate` 收的是度數，轉了 0.785 度、不是 45 度（稍微斜的邊也有蓋一部分的像素，所以照樣通過）；改成 45 度，照樣通過。
- **設計的調整**（README 的「詳細設計」的 compositor）：effect 不另外帶合成的圓角，effect 的 clip 就是那個圓角的 clip；render surface 的 clip 是 effect 的 clip 和它裡面所有東西的 clip 的共同祖先（跳出 effect 的 clip 的 fixed 盒子）；在 compositor 的 effect 裡的 layer 的 damage 不照 clip 裁。
- **mutation test**（`mutants-2a.toml`，20 個，全部抓到）：寫 spec 前補了 4 個測試：只平移小數像素的 render surface（沒有取整數抓不到）、並排和巢狀（分組的邏輯）、和它的軸對齊的 clip 裁它的 quad（沒有測試走到）、多個 pass 的上限；opacity 0 的測試改成看 raster 了幾個 tile（frame 的 resource 只有畫的，看不出「不畫的照樣 raster」）。抓到的：opacity 控制一個也有、合成的控制一個沒有、子 render surface 照它控制的數、opacity 0 照畫、opacity 0 裡面的照畫、不畫的照樣 raster、每個 layer 重開一個組、render surface 的 clip 不是 effect 的、不包住跳出的 layer、layer 的 clip 不停、只平移的不取整數、沒有 render surface 的 effect 不淡、畫它的 quad 不淡、不圓、不裁、不照它的軸裁、pass 的 id 和 root 的一樣、畫它的 quad 不在 effect 的地方、裡面的 layer 照 document 畫、多個 pass 各自用滿上限。
- **跑過的**：`cargo test -p compositor -p renderer -p viz -p gfx` 全過（compositor 162、gfx 28、renderer 128、viz 93）；`cargo clippy -p compositor -p renderer -p viz --all-targets -- -D warnings`；`sanity.py` 的 numerics、deps、spans、boundary、unsafe、tests、docs。compositor 畫 frame 的那一段整個改寫了，所以也跑了 `python3 scripts/test.py reftest`（156，0 個非預期的結果）、`python3 scripts/test.py scenarios`（102 次，0 失敗）：沒有 effect 交給 compositor 時畫出來和以前一樣。

### 第 2b 段（2026-11-29 到 11-30，Linux）

- **決定**：第 9 條（轉過的圓角用它的空間的 render surface，第 4 條只剩 `clip-path`）、第 10 條（K3：有條件的 render surface 底下的 clip 照 Blink 保守地判斷，加上裁 quad）。
- **新的測試**：paint 的 `layerize::` 5 個（filter 底下沒有自成的 layer、layer 不畫交出去的 effect、轉過的 opacity 底下的 clip、轉過的 opacity 可能帶的 clip，canvas 在 opacity 裡的改寫）；renderer 的 `compositing::tests::the_effects_around_the_layers_are_the_compositors`；reftest 5 份（`effects/opacity-group-fixed`、`opacity-scroller`、`rounded-in-rounded-scroller`、`canvas-opacity`，`transforms/scroller-turned-rounded`）；browser 的 `a_container_layer_in_a_render_surface_scrolls_while_script_keeps_the_main_thread_busy`；`about:demo` 和 `pages/turned.html` 的轉過的盒子加上圓角和 opacity（情境 `demo-turned`）。
- **改了的測試**：原本拿「opacity」「兩層圓角」「轉過的圓角」當「不成為 layer」的例子的（paint 的 layerize、hit test、raster invalidation，renderer 的 compositing、frame view），opacity 改成 `filter: opacity(…)`（畫出來一樣、第 3 段之前照樣不成為 layer；第 3 段要再看），圓角的改成成為 layer、再看合成了哪些 effect；sticky 的 `faded` 改成 filter（`unscrolled` 要一個 compositor 不移動的）。
- **找到的事**：
  - 第 2 段開始前在 `docs/limitations.md` 加的那一條（fixed 盒子在祖先的 filter 底下自成 layer）不成立：`filter` 讓它成為 fixed 後代的 containing block，machopo 也這樣做，fixed 盒子跟著它捲動；刪掉那一條。`handed_effects` 本來排除 filter 的那段也因此走不到（filter 底下沒有自成的 layer），拿掉了。
  - 寫 K3 的測試時一度以為分析錯了：opacity 底下有一般的內容時，那個 layer 的 clip 是 root 的（裡面的 clip 畫進 layer），opacity 的組因此在 root 的 clip，轉過的 clip 在 layer 的 quad 上、裁 quad 就對，不必合成；測試改成 opacity 底下只有 canvas（它們的 clip 都是那個轉過的 clip）。
- **mutation test**（`mutants-2b.toml`，16 個，最後都抓到）：寫 spec 前補了 4 個測試（filter 底下、layer 不畫交出去的 effect、K3 的兩個方向），renderer 的測試加上合成的軸對齊 effect 的 clip。第一輪 3 個沒抓到，都補了測試：只在 canvas 上的 opacity（測試的 canvas 有邊框，effect 本來就跨兩個 layer）、不在交出去的 effect 的邊界切 layer（測試的頁面裡 effect 前後剛好換了 layer 的種類）、effect 的組不包住它的 layer 的 clip（寫 K3 的測試時第一個版本正是這種情況，留下來當它的測試）；第二輪「不切 layer」還沒抓到是 spec 指定了 renderer 的測試，改成 paint 的之後抓到。抓到的：跨兩個 layer 的不交、canvas 上的不交、不切、layer 畫交出去的 effect、filter 底下可以是 layer、組不包住 layer 的 clip、圓角不合成、軸對齊不合成、圓角照 bearer 裁、opacity 的 render surface 不算可能的 target、不算可能的 bearer、每個 layer 各自的 effect、交出去的 opacity 不要 render surface、合成的軸對齊的 clip 是那個 clip、合成的圓角的 clip 是外面一層、compositor 的組不包住 layer 的 clip。
- **k**（第 5 條）：暫時在 aggregator 記下每個 client 每個 frame 用掉幾倍（沒有留下），跑情境 102 次和 reftest 161 個：64 個 frame 有 pass，最多 1.66 倍（`about:demo` 的轉過的盒子），其次 1 倍（分頁的圓角）和以下；k 定為 8。
- **WPT**：`css/css-transforms css/css-backgrounds css/css-masking css/css-overflow css/css-position css/filter-effects html/canvas css/css-color css/compositing css/cssom-view css/css-contain`（3290 個測試、28086 個 check），0 個非預期的結果。
- **reftest**：`python3 scripts/test.py reftest`（161，0 個非預期的結果：原本的 156 個和新的 5 個；`opacity-group-fixed` 原本差 65）。
- **第 2 段做完時**：`cargo fmt --check`；`sanity.py` 的 numerics、docs、boundary、deps、tests、unsafe、spans；`cargo clippy --workspace --all-targets -- -D warnings` 第一次抓到 `composited_effects` 裡的 `at - 1`、`at + 1`（整數運算的規則），改成 `checked_sub`、`saturating_add`。`cargo test --workspace --no-fail-fast` 第一次 5232 通過、1 失敗：browser 的 `scrolling_a_container_layer_rasters_nothing_again` 拿 opacity 當不成為 layer 的例子，改成 filter，opacity 的改成成為 layer、捲動不重新 raster；改了之後 5231 通過、2 失敗，都是 shell 的時序：`devtools_log::a_new_window_a_click_doesnt_open_is_logged_at_the_document`（RFC 0132 記下的），和 `script::an_idle_period_ends_at_the_next_frame_once_frames_are_drawn`（`load` 之後 100 ms 要求 idle callback，假設那時沒有 frame 在畫；整個 workspace 一起跑、機器很忙時 load 的 frame 還在畫，idle period 被截到下一個 frame，第一個值是 `false`；頁面沒有 effect，畫 frame 的結果和改動前一樣），兩個單獨跑三次都過，idle 的那個單獨跑 20 次都過。
- **第 2 段的驗收**：`python3 scripts/test.py reftest`（161，0 個非預期的結果）、`python3 scripts/test.py scenarios`（102 次，0 失敗）、`python3 scripts/test.py scenarios --window`（Wayland，77 次，0 失敗；`pipe --window` 通過），看過 `demo-turned` 的截圖（轉過、有圓角、淡出的盒子：圓角平滑，邊框沿著圓角，捲過的列裁在圓角矩形裡）。

### 第 3a 段（2026-11-30，Linux）

- **決定**：第 11 條（第 3 段分成 3a、3b）；第 12 條（CM2：color matrix 不能先乘成一個，最後的幾個由畫 pass 的 quad 乘）。先照每個 color matrix 都另外畫做完、測過，寫報告時發現和第 3 條寫的不同，讓使用者決定之後改成 CM2：quad 的 shader 多一個每個 quad 的 uniform（group 1，dynamic offset），color matrix 的 WGSL 兩個 shader 共用一份。
- **新的測試**：`protocol` 的 `a_passs_filters_are_so_many_at_most_of_numbers_that_draw`；`viz` 的 `surface_aggregator::tests::a_clients_pass_keeps_its_filters`、`shader_tests::the_filters_shaders_are_valid_wgsl`、`filters::tests::a_kernel_is_read_in_bilinear_taps`、`filters::tests::a_quad_multiplies_in_the_last_color_matrices`、`wgpu_renderer::drawing_tests` 9 個（blur、color matrix、陰影、串起來的，和 raster 畫的直接比；texture 的邊；最大的 sigma；texture 留給下一個 frame；color matrix 的順序、在 blur 前後、超過 8 個；quad 乘的不影響別的 quad）；`raster` 的 `a_blur_past_the_largest_is_the_largest`。和 raster 比的像素測試用同一份 `compositor_paint` 的 display list 給 raster 畫、手組的帶 filter 的 frame 給 Viz 畫（`viz` 的 dev-dependency 多了 `compositor_paint` 和 `raster`）。
- **和 raster 的差**：GPU 上每個通道最多差 1，`MACHOPO_GPU_ADAPTER=cpu` 的 adapter 最多 3（σ 8，縮小兩次：它的雙線性取樣的權重比較粗）；測試容許 3（color matrix 1）。
- **找到的事**：
  - 很大的 sigma（例如 `blur(1e30px)`）平方之後是無限大，`vello_common` 的規劃一直縮小下去、停不下來：Viz 照收的話整條 Viz thread 卡住（mutation test 拿掉上限時 hung）。raster 把它交給 vello 時，vello 整個略過那個 layer（畫出來是頁面，沒有內容）。照 Skia 的 `SkBlurImageFilter`（`kMaxSigma = 532`：「ensures consistent behaviour between the GPU and raster paths」）兩邊都把 device 空間的 sigma 夾到 532（`compositor_paint::MAX_BLUR_SIGMA`；Viz 的同值，測試比對兩者相同）；`check` 不拒收大的 sigma（合法的 CSS 給得出來）。
  - texture 外面：取樣器的 clamp-to-edge 會把邊重複出去，vello_cpu 和 Skia（decal）把外面當成透明；改成取樣碰到邊時自己讀四個 texel、外面的是透明。內容貼著 texture 的邊時 blur 比 raster 淡一點（縮小的那幾層從同一個原點開始，擴散到邊外面的沒有 texel 收；raster 的 layer 四周有空間）：σ 3 時邊上的 alpha 是 116，raster 145。compositor 在會擴散的 filter 四周留空間（第 3b 段），只有 clip 切掉的地方會貼邊，離看得到的地方至少 3σ。
  - 設計的調整：filter 放在 `CompositorRenderPass` 上（Chromium 也是），不放在畫它的 quad 上；`check` 每個 pass 最多 32 個。
- **mutation test**（`mutants-3a.toml`，35 個，最後都抓到；改成 CM2 之後加了 9 個，整份再跑一次）：寫 spec 前補了 color matrix 會加常數的那一個（invert：原本的兩個矩陣最後一行都是 0，「不加常數」抓不到）、`LinearKernel` 的單元測試（剩一個的 tap 在 σ 很小的 kernel 的尾巴，像素差在容許以內）、texture 留給下一個 frame 的測試。第一輪 1 個沒抓到：「raster 的 sigma 沒有上限」：測試的小方塊在 532 時模糊到看不見，和 vello 略過的頁面一樣；改成一大片紅色（532 時中間照樣是紅的）之後抓到。1 個 mutant 寫錯、編不過，改了之後抓到。拿掉 Viz 的上限的 hung（300 秒，算抓到）。抓到的：`check` 的四條（個數、blur 的負 sigma、陰影的數、color matrix 的數）；aggregator 丟掉 filter；畫 pass 的 quad 畫沒套過的、filter 沒畫、畫上一個 frame 套過的、texture 不留給下一個 frame、上一個 frame 的不拿來用、沒用到的不放；邊外面是邊；縮小的取樣位置（兩個）、放大的方向、blur 沒有中間的、兩兩合成的位置、剩一個的位置、只模糊一個方向；color matrix 不先除 alpha、不乘回去、不加常數；陰影反方向移動、原本的不畫在上面；另外畫的 color matrix 什麼都沒做、quad 的從最後一個不是的開始（含它）、quad 收任意多個、收不到 8 個、只乘一個（數或 shader 的迴圈）、畫 pass 的 quad 不乘、之後的 quad 沿用前一個的、最後的那幾個也另外畫（乘兩次）。
- **跑過的**：`cargo test -p protocol -p viz -p raster -p compositor_paint` 全過（`viz` 106，`raster` 103）；`viz` 也在 `MACHOPO_GPU_ADAPTER=cpu` 跑過（106）；`cargo clippy -p viz -p raster -p compositor_paint -p protocol --all-targets -- -D warnings`；`sanity.py` 的 numerics、deps、spans、boundary、unsafe、tests、docs。compositor 和 paint 沒動（還不產生 filter），畫面不變。
- **視窗**：quad 的 shader 和 pipeline 多了 color matrix 的 uniform（每個 quad 都綁，視窗那一層）：`python3 scripts/test.py reftest`（161，0 個非預期的結果）、`python3 scripts/test.py scenarios`（102 次，0 失敗）、`python3 scripts/test.py scenarios --window`（Wayland，77 次，0 失敗；`pipe --window` 通過），看過 `demo-turned` 的截圖（轉過、有圓角、淡出的盒子和以前一樣）。

### 第 3b 段（2026-11-30，Linux）

- **決定**：沒有新的；照第 3、7、11 條和 cc 的做法（filter 一定有 render surface、`filters_scale`、`MapRect`、`ExpandClipForPixelMovingFilter`）。
- **新的測試**：paint 的 `layerize::` 5 個（filter 底下的捲動容器、filter 在 layer 的 clip 外面、document 的 layer 留在第一個、filter 的 render surface 一定有），`raster_invalidation::a_changed_filter_the_compositor_draws_rasters_nothing_again`；renderer 的 `compositing::tests::a_filter_around_layers_is_the_compositors`；compositor 的 `layer_tree_host_impl::tests::` 8 個（filter 的 pass 和範圍、縮放、換成 Viz 的數、擴散進畫面的 tile、interest rect、tile 的記憶體、damage、什麼都看不到和 reach 無限大）；viz 的 `a_drop_shadow_then_a_color_matrix_is_drawn_as_raster_draws_it`；reftest 4 份；browser 的端對端加了 `filtered`。
- **改了的測試**：拿 filter 當「不成為 layer」的測試，hit test 改成直接告訴 paint 哪些容器是 layer（`Page::with_layers`，原本的 8 個）；layerize、raster invalidation 改用 `overflow: clip`（有 clip、不是捲動容器）或壓扁的空間（`scale(0, 1)`），canvas 和 sticky 的改成壓扁；renderer 的兩個走整條 pipeline、需要一個有東西可捲但不是 layer 的容器（`the_scroll_tree_has_the_containers_that_are_layers_and_their_regions`、`a_sticky_boxs_node_has_its_constraints`）改用 `clip-path: inset(0)`：第 4 段讓 `clip-path` 底下的也成為 layer 時要再改（那時不再有 CSS 做得到，要讓 renderer 的 pipeline 能指定，或改成只用壓扁的）。browser 的 `scrolling_a_container_layer_rasters_nothing_again` 的 `/filtered` 改成不重新 raster。
- **找到的問題**（實作時，在 commit 之前）：
  - filter 在捲動容器自己身上、背景沒畫東西時，filter 的 chunk 全在捲動容器的 layer 裡，照第 7 條不交、畫進那個 layer；可是 layer 的 clip 在 filter 裡面，compositor 會把 filter 擴散出去的部分裁掉，paint 的檢查（effect 在 layer 的 clip 底下）也在 renderer 裡 panic（browser 的 `scrolling_a_container_layer_rasters_nothing_again` 的 `/filtered` 抓到）。照 Blink 的 `CanUpcastWith` 補一條：有 filter、output clip 不在 layer 的 clip 外面的也交。
  - document 的 layer 的第一個 chunk 就在交出去的 effect 裡時，`split_at_effects` 把整個第一個 layer 切進 effect，renderer 讓第一個 layer 不透明、白色背景，背景就進了 filter 的 render surface（陰影落在整頁的外面，`shadow-scroller` 的 reftest 抓到）。2b 的 opacity 看不出來（白色淡一半疊在白色上還是白色）。改成前面留一個空的 document layer。
  - raster invalidation 比 chunk 的整串 effect，連交給 compositor、layer 不畫的也比：改了交出去的 opacity（2b 起）或 filter 會重新 raster 它的 layer，filter 擴散的範圍也多算。改成只比 layer 自己畫的。
  - paint 和 raster 各有一份 filter 的 reach，compositor 也要用：合成一個 `ImageFilter::reach`。
- **WPT**：`css/filter-effects/clip-under-filter-001.html`、`-002.html` 的容器（內容超出、有東西可捲）成為 filter 底下的 layer，blur 改由 Viz 畫，和參考頁的 raster 差最多 5、11247 個像素：兩邊的規劃一樣，縮小的格子起點的奇偶不同（Viz 的 pass 從畫到的範圍往外 3σ，raster 的 layer 照 tile 往外留 `ceil(reach) + 1`；raster 自己不同 tile 的起點也不同），在 metadata 記 `fuzzy`。其他 `css/filter-effects css/css-transforms css/css-backgrounds css/css-masking css/css-overflow css/css-position html/canvas css/css-color css/compositing css/cssom-view css/css-contain`（3290 個測試、28086 個 check）沒有其他非預期的結果。
- **reftest**：`python3 scripts/test.py reftest`（165，0 個非預期的結果：原本的 161 個和新的 4 個）。
- **mutation test**（`mutants-3b.toml`，20 個，全部抓到）：寫 spec 前補了 3 個測試（什麼都看不到的 filter 不建 pass、reach 大到無限的照樣畫、tile 記憶體的順序），拿掉兩處走不到的：`handed_effects` 把交出去的 effect 往外傳（外面的 effect 自己的 chunk 畫在捲動容器的 layer 外面，本來就跨兩個 layer、會交）、`grown_by_filters` 的空矩形判斷（viewport 和 damage 都不是空的）。第一輪 21 個、1 個沒抓到：filter 的 reach 的上限（1e6 CSS px）。`RectF` 的交集和聯集取邊的大小，`f32::min`、`max` 略過 NaN，reach 無限大時（遠邊是 NaN）照樣是「到處都看得到」、畫得出來，平移和轉過的空間都是（測試加了轉過的），上限是多餘的，拿掉。抓到的：filter 在 layer 的 clip 外面時畫進去、document 的 layer 切進 effect、filter 的 render surface 當成可能沒有、交出去的 effect 改了重新 raster、renderer 的 effect 沒有 filter、理由是 opacity；sigma 沒照比例、矩陣和位移不是有限的、個數沒有上限、blur 只擴兩個 sigma、陰影的位移沒取絕對值、pass 沒往外擴、什麼都沒畫也擴、pass 沒有 filter、畫的範圍只是 viewport、tile 記憶體不算擴散進來的、interest rect 不擴、矩形沒往外擴、damage 不擴。
- **第 3 段做完時**：`cargo fmt --check`；`sanity.py` 的 numerics、docs、boundary、deps、tests、unsafe、spans；`cargo clippy --workspace --all-targets -- -D warnings`；`cargo test --workspace --no-fail-fast` 5263 通過、0 失敗、1 忽略。
- **第 3 段的驗收**：`python3 scripts/test.py reftest`（165，0 個非預期的結果）、`python3 scripts/test.py scenarios`（102 次，0 失敗）、`python3 scripts/test.py scenarios --window`（Wayland，77 次，0 失敗；`pipe --window` 通過），看過 `demo-turned` 的截圖（轉過的盒子的陰影跟著它轉、在它下方，圓角平滑，捲過的列裁在圓角矩形裡）。

### 第 4 段（2026-11-30，Linux）

- **決定**：第 13 條（W3：compositor 照 `clip-path` 的路徑判斷滾輪）、第 14 條（S1：不分段）。
- **新的測試**：`gfx` 的 `a_rect_oval_or_rounded_rect_alone_is_what_the_path_is`；paint 的 `artifact::a_clip_path_of_a_rounded_rect_alone_is_a_rounded_clip`、`layerize::a_scroller_under_a_clip_path_is_a_layer`，`layerize::a_clip_on_a_filters_axes_is_drawn_into_its_render_surface` 加了 `clip-path`；renderer 的 `compositing::tests::a_path_clips_mask_layer_is_last_in_its_effect`；compositor 的 `a_wheel_picks_a_container_inside_a_path_clips_paths`、`a_mask_layers_quads_are_drawn_dst_in_its_clear_tiles_too`；protocol 的 `a_mask_is_in_a_pass_not_the_roots`；viz 的 `a_mask_keeps_only_what_it_covers`、`a_clients_pass_keeps_its_masks`；reftest 3 份；browser 的端對端加了 `clipped`。
- **改了的測試**：拿 `clip-path` 當「不成為 layer」的（3b 留下的 renderer 的兩個、layerize 的一個）：沒有 CSS 能讓有東西可捲的容器不是 layer 了（壓扁的除外，它也不進 region），renderer 的兩個改成直接指定哪些容器是 layer：`composited` 由 `FrameView` 算一次、傳給 `PaintArtifactCompositor::update`，layerize（`paint::layerize_with`）和 scroll tree 用同一份（原本三處各算一次），測試的 `compose_layers` 換成自己的；layerize 的改成「沒東西可捲、壓扁的照舊畫進去」。paint 的 artifact 測試裡 `inset()`、一個 `<rect>` 的 `<clipPath>` 現在是矩形的 clip，改用多邊形當路徑的例子。
- **找到的事**（實作時）：
  - mask layer 路徑外的 tile 是透明的單色，compositor 原本略過透明的 tile：不畫的話 `DstIn` 擦不掉它底下的（Viz 的像素測試顯示 `DstIn` 只改得到畫到的地方）。mask layer（`DstIn`）的透明 tile 也畫。
  - `gfx::Path` 多了記下的圓角矩形（48 bytes），layout 帶著 `Path` 的 enum 的變體因此大太多（clippy 的 `large_enum_variant`）；改成 `Box`，只在空路徑上加形狀時配置一次。
  - `circle()` 的 `clip-path` 當成圓角的 clip 之後由 Viz 的 shader 反鋸齒，和 vello 畫的參考頁在邊上差最多 24（140 個像素，和 2b 的圓角 reftest 一樣容許）。
  - 3b 時記的 `devtools_log::a_new_window_a_click_doesnt_open_is_logged_at_the_document` 在整套一起跑時又逾時一次；單獨跑 5 次都過。
  - `gfx::Path` 的 `PartialEq` 原本是 derive 的，記下的形狀也比：`add_rect` 和 `polygons` 做的同樣的矩形變成不相等（layout 的 `svg::rects_and_their_corners` 在整個 workspace 跑時抓到）。記下的形狀是從點推得出來的，改成只比點和填色規則（Skia 的 `SkPath::operator==` 也一樣），加了 `paths_are_the_same_by_their_segments`。
- **mutation test**（`mutants-4.toml`，24 個，全部抓到；改了 `Path` 的相等之後加了一個，只跑那一個）：寫 spec 前補了 3 個測試（mask 的範圍取整數像素、Viz 不畫 root pass 裡的 mask、aggregator 保留混合），K3 的測試加了 `clip-path`（路徑的 render surface 一定有）。抓到的：`Path` 的圓角矩形在加線、合併、轉或翻、加在別的之後還留著，縮放沒縮半徑，橢圓不記；圓角矩形的 `clip-path` 照舊是路徑；路徑的 clip 不合成 effect、它的 render surface 當成可能沒有；沒有 mask layer、每次重做、fixed 盒子裡的不 fixed、混合是 `SrcOver`、範圍不取整數、effect 的理由是 opacity；mask 的透明 tile 被略過、layer 的混合沒帶到 quad；滾輪不照路徑；`check` 收 root 的 mask；Viz 的 `DstIn` 不擦、不換 pipeline、root 的 mask 照畫；aggregator 丟掉混合；路徑相等時不比填色規則。
- **reftest 和 WPT**：`python3 scripts/test.py reftest`（168，0 個非預期的結果：原本的 165 個和新的 3 個）；`python3 scripts/test.py wpt css/css-masking css/filter-effects css/css-transforms css/css-backgrounds css/css-overflow css/css-position html/canvas css/css-color css/compositing css/cssom-view css/css-contain css/css-shapes svg/painting`（3308 個測試、30608 個 check），0 個非預期的結果。
- **第 4 段做完時**：`cargo fmt --check`；`sanity.py` 的 numerics、docs、boundary、deps、tests、unsafe、spans；`cargo clippy --workspace --all-targets -- -D warnings`；`cargo test --workspace --no-fail-fast` 第一次 5271 通過、1 失敗（上面 `Path` 的相等），改了之後 5273 通過、0 失敗、1 忽略。
- **第 4 段的驗收**：`python3 scripts/test.py reftest`（168，0 個非預期的結果）、`python3 scripts/test.py scenarios`（102 次，0 失敗）、`python3 scripts/test.py scenarios --window`（Wayland，77 次，0 失敗；`pipe --window` 通過）。這三個在改 `Path` 的相等之前跑：相等只讓多一些路徑算成一樣（raster invalidation 少重畫），不改畫出來的。


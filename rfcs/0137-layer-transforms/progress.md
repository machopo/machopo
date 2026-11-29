# RFC 0137 的進度：compositor 和 Viz 的 2D 矩陣

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-29。Linux（Fedora，x86_64，AMD Radeon 890M，Vulkan）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. protocol 和 Viz 會畫帶矩陣的 quad（`gfx` 的方法、`SharedQuadState` 的 `quad_to_target_transform` 和 `quad_layer_rect`、aggregator 接起矩陣、`WgpuRenderer` 的齊次座標、取樣和 per-edge AA） | 做完 | 2026-11-29 |
| 1b. compositor 的矩陣、raster 比例、tile 的邊框和 clip（`TransformNode` 的矩陣和 `to_document`、quad 在 content 空間、二維的理想 raster 比例和 `raster` 的參數、tile 的 border texel、clip 的分類和裁 quad、可見範圍和 interest rect 反向對應） | 做完 | 2026-11-29 |
| 2a. 輸入照矩陣算（compositor thread 的 hit test 和 frame 歸屬、paint 的 hit test region 和歸屬的 rect） | 做完 | 2026-11-29 |
| 2b. 轉過、縮放的捲動容器和 canvas 成為 layer（`can_be_layer`、`compositing.rs` 照抄矩陣、`picked_box`、`painted_rect`、reftest、WPT、端對端、情境、量比例一直在變的成本） | 做完 | 2026-11-29 |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `gfx::Transform` 的 `preserves_2d_axis_alignment`（縮放、平移、四分之一圈保持；其他的轉和 skew 不保持）、`is_invertible`（壓扁、無限大、NaN 不可逆）、`map_vector`（不含平移） | `cargo test -p gfx --lib -- axis_alignment invertible transform_then` |
| Viz 照矩陣算 quad 的角：只平移到整數像素的不反鋸齒；layer 的外邊往外推輸出的半個像素、到邊的距離從 -0.5 開始（轉過、不等比例縮放都是）；tile 在 layer 裡面的邊不推、不反鋸齒；不可逆的不畫；雙線性只在只平移到整數像素、和來源一樣大時降成最近點 | `cargo test -p viz --lib -- wgpu_renderer::tests` |
| 畫出來的：轉過的 quad 和它的 texture 在矩陣放的地方；轉過的 layer 的邊反鋸齒（沒有 `quad_layer_rect` 時不）；平移半個像素的 layer 的邊的像素蓋一半；轉過的 layer 的兩個 tile 之間沒有縫；矩陣不可逆的不畫、下一個照畫 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests`（GPU；`MACHOPO_GPU_ADAPTER=cpu` 時 CPU 的 adapter） |
| aggregator：嵌入的 surface 的 quad 的矩陣接在嵌入它的 quad 的矩陣和位置之後，`rect` 留在自己的空間，`quad_layer_rect` 跟著，clip 對應過去 | `cargo test -p viz --lib -- surface_aggregator::` |
| `CompositorFrame::check` 不檢查矩陣（NaN、無限大、不可逆的都不是壞訊息） | `cargo test -p protocol --lib -- viz::tests::odd_coordinates_can_be_right` |
| compositor 照舊送 identity：畫面不變 | `python3 scripts/test.py reftest` |
| `gfx`：`Vector2dF`、`scale_components_2d`（轉了也是兩軸的長度）、`RRectF::map`（縮放、翻轉、四分之一圈時角跟著，其他的轉不行） | `cargo test -p gfx --lib -- scale_components rounded_rect` |
| `raster` 和 `compositor_paint` 的比例是兩軸的：拉伸只在那一軸、tile 找得到它畫的 op；單色的判斷照兩軸的比例 | `cargo test -p raster --lib -- a_scale_along_each_axis`、`cargo test -p compositor_paint --lib -- a_tile_is_of_one_color_at_a_scale` |
| compositor 的 property tree：矩陣接在 parent 的之後、捲動接在節點的矩陣之後；只平移的一串照原本的順序加；clip 照誰的軸分類（document 的 scissor、layer 的裁 quad、四分之一圈也是 document 的、縮放的圓角） | `cargo test -p compositor --lib -- property_trees::tests::a_nodes_space property_trees::tests::a_clip_is_drawn` |
| compositor 畫 frame：轉過的 layer 的 quad 在 content 空間、矩陣、`quad_layer_rect`；縮放的照兩軸的比例 raster；raster 比例的上下限；壓扁的不畫、不建 tile；轉過的長 layer 只有 viewport 附近的 tile；轉過的 damage；tile 的 border 是鄰居的像素、碰到 border 的 invalidation 兩個 tile 都重新 raster；轉過的捲動容器的 clip 裁掉 quad 和 layer rect、捲動時跟著 | `cargo test -p compositor --lib -- layer_tree_host_impl::tests::a_turned layer_tree_host_impl::tests::a_scaled layer_tree_host_impl::tests::a_layers_raster_scale layer_tree_host_impl::tests::a_layer_scaled_to_nothing layer_tree_host_impl::tests::a_tiles_border` |
| tile 加了邊框、quad 改在 content 空間之後畫面不變（只平移的 layer 照舊對齊像素、取最近點） | `python3 scripts/test.py reftest`、`python3 scripts/test.py scenarios` |
| compositor thread 的滾輪找轉過的容器：在它轉過的 border box 裡（不是外接矩形），region 在它的內容空間、跟著捲動；壓扁的找不到；frame 歸屬的 rect 一樣 | `cargo test -p compositor --lib -- property_trees::tests::a_wheel_picks_a_turned property_trees::tests::a_frame_in_a_turned` |
| 縮放、轉過、skew 的捲動容器和 canvas 成為 layer，壓扁的、轉過又有圓角的、裡外轉的角度不同的不成為；轉過的容器裡的 sticky 盒子的 layer 在它自己的空間 | `cargo test -p paint --test it -- layerize::` |
| 成為 layer 的轉過、縮放的捲動容器和 canvas 畫出來和直接畫的一樣（轉 90 度、放大的完全一樣；轉 30 度的只差邊緣的反鋸齒） | `python3 scripts/test.py reftest transforms/` |
| main thread 忙的時候滾輪照樣捲轉了 90 度的容器（照它自己的方向），之後點到轉進畫面的連結 | `cargo test -p browser --test it -- a_turned_container_layer_scrolls` |
| 在視窗裡：`about:demo` 的轉過又放大的捲動容器，main thread 忙的時候照樣捲，之後點到捲進來的那一列 | `python3 scripts/test.py scenarios demo-turned`（`--window` 在真的視窗裡） |
| 放大的容器的內容超出 border box 的那一圈，compositor 照樣找到它（和 main thread 一樣） | `cargo test -p paint --test it -- hit_test::the_region_covers_a_scaled_containers_rounded_clip` |
| paint 的 region 在轉過的容器（測試裡標成 layer）的內容空間：同方向的是精確的矩形，再轉 90 度的也是，平移裡再轉的照順序，轉 45 度的取外接矩形；轉過的 iframe 和蓋在它上面的轉過的盒子的歸屬標成不知道，轉 90 度的照舊知道 | `cargo test -p paint --test it -- a_turned` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1a 段（2026-11-29，Linux）

- **新的測試**：`gfx` 的 `axis_alignment_is_kept_by_scales_and_quarter_turns`、`what_flattens_or_isnt_finite_isnt_invertible`，`transform_then_applies_the_inner_first` 加上 `map_vector`；`viz` 的 `wgpu_renderer::tests` 6 個（角、外推、tile 的內邊、不等比例縮放、不可逆、取樣的判斷）、`wgpu_renderer::drawing_tests` 5 個（位置和 texture 的方向、反鋸齒、半個像素的覆蓋、tile 之間沒有縫、不可逆的不畫）、`surface_aggregator::tests::an_embedded_surfaces_quads_keep_their_matrices_after_its_quads`；`protocol` 的 `odd_coordinates_can_be_right` 加上矩陣和 `quad_layer_rect`。aggregator 的測試的 `quads` 改成回傳 quad 畫在哪裡（`rect` 照矩陣對應過去）。
- **mutation test**（`mutants-1a.toml`，25 個，全部抓到）：`gfx` 的軸對齊（四分之一圈、skew）、可逆（無限大）、`map_vector`（加上平移）；`WgpuRenderer` 的不可逆的照畫、轉過的當成只平移、平移半個像素當成整數、tile 的內邊反鋸齒（左邊一個、全部一個：`a_turned_layers_tiles_meet_without_a_seam` 抓到）、邊不往外推、x 的距離用錯的邊、左邊的距離反向、沒反鋸齒的邊也有距離、外推的 texture 座標沒照 texture 縮放、邊上的像素沒蓋一半（`a_layer_moved_by_part_of_a_pixel_covers_the_pixels_it_crosses_in_part`）、shader 只看左、上兩個邊、拉伸的 texture 一律最近點、大小不同的當成 1:1、頂點的 w 不是 1；aggregator 的矩陣沒接、沒移到 quad 的位置、clip 沒對應、surface 的 clip 不在 quad 畫的地方、丟掉 `quad_layer_rect`、圓角的 clip 沒移。寫 spec 時發現原本的測試抓不到「x 的距離用錯的邊」（轉過和縮放的都是等比例的）和 shader 的覆蓋率差半個像素，補了 `a_stretched_quads_edges_go_out_half_a_pixel_each_way` 和半個像素的像素測試。拿掉「降成最近點」的判斷（一律雙線性）畫出來的一樣，沒有放進 spec，記在 `docs/test-gaps.md` 的「等價、不用處理的 mutation」。
- **跑過的**：`cargo test -p gfx -p protocol -p viz -p compositor` 全過（`gfx` 25，`protocol` 20 + 13，`viz` 73，`compositor` 137）；`viz` 的 `drawing_tests` 也在 `MACHOPO_GPU_ADAPTER=cpu` 跑過（30）；`cargo clippy -p gfx -p protocol -p viz -p compositor --all-targets -- -D warnings`；`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs；`python3 scripts/test.py reftest`（152，0 個非預期的結果）。
- **視窗**：改了 `WgpuRenderer`（視窗那一層）：`python3 scripts/test.py scenarios`（99 次，0 失敗）、`python3 scripts/test.py scenarios --window`（Wayland，75 次，0 失敗；`pipe --window` 通過），看過 `target/automation-results/` 的截圖（`rounded` 的圓角捲動容器、Browser 的 UI 和以前一樣）。

### 第 1b 段（2026-11-29，Linux）

- **新的測試**：`gfx` 的 `scale_components_are_the_lengths_the_axes_map_to`、`a_rounded_rect_maps_where_the_axes_are_kept`；`raster` 的 `a_scale_along_each_axis_stretches_along_each`；`compositor_paint` 的 `a_tile_is_of_one_color_at_a_scale_along_each_axis`；compositor 的 `property_trees::tests` 2 個（矩陣和捲動的順序、clip 照誰的軸分類）、`layer_tree_host_impl::tests` 12 個（轉過的 layer 的矩陣和 `quad_layer_rect`、縮放的照兩軸 raster、raster 比例的上下限、壓扁的不畫、轉過的長 layer 的 tile、轉過的 damage、tile 的 border 和 invalidation、轉過的捲動容器的 clip 裁 quad、小數位置的 layer 對齊像素、tile 照 texel 算記憶體、texture layer 在 2x 的 damage），tiling 的測試加上 `tiles_in` 在 tile 邊上的情況。
- **改了的測試**：tile 有了邊框，64 的 tile 相隔 62：記憶體和 tile 數的測試把 layer 和 viewport 改成合乎新格子的大小（250 寬的 layer 四個 tile、249×124 的 viewport 兩排，每個 tile 的 texel 照舊 64×64），其他的照新的格子改數字；quad 在 content 空間，看位置的測試改用 `drawn_at`（照矩陣對應過去）、看「被 clip 的 quad」的改看 `clip_rect`（每個 layer 都有自己的 state 了）；tile 的 quad 要雙線性取樣，看 `nearest_neighbor` 的 texture layer 測試改看矩陣是不是整數的平移。單色的 tile 的測試：border 讓相鄰的 tile 也碰到填色，紅色那一欄旁邊的 tile 照樣 raster。
- **mutation test**（`mutants-1b.toml`，38 個）：第一輪 34 個抓到、4 個沒抓到，補了測試之後都抓到：
  - 平移的 clip 沒移：現有的測試的 clip 都在沒平移的空間（只有圓角的那個看了），`a_rounded_container_layers_quads_carry_its_corners` 加上 `clip_rect`。
  - 只平移的 layer 沒對齊像素：容器的捲動位移在 `drawn_scroll_offsets` 就對齊了，原本就沒有測試碰到 layer 本身在小數位置的情況，補了 `a_layer_only_moved_is_drawn_on_whole_pixels`。
  - tile 照 bounds 算記憶體：記憶體的測試裡 bounds 和 texel 只差一點，結果一樣，補了 `a_tile_takes_its_borders_bytes_too`。
  - texture layer 的 content 在 1x：那個比例只在 damage 用到，原本的測試都在 1x，補了 `a_texture_layers_damage_is_at_the_devices_scale`。
  - 抓到的：`gfx` 的長度、縮放分量、圓角矩形（轉了不拒絕、翻轉的角、四分之一圈的半徑）；`raster` 找 op 和播放、`compositor_paint` 的單色判斷用錯的軸；property tree 的矩陣順序、clip 的分類（轉過的當成軸對齊、layer 的軸的沒對應、圓角沒對應或沒移）；compositor 的轉過的 layer 沒縮回 raster 比例、沒乘裝置比例、raster 比例的上下限和上限（五倍、最小、10000、`i32`）、tile 的邊框（沒有、數錯、往前、左邊沒有、`tiles_in` 的頭尾）、border 上的 invalidation、texture 座標、raster 沒有 border、quad 沒裁、layer rect 沒裁、可見範圍和 interest rect 沒對應、damage 沒對應。
- **跑過的**：`cargo test -p gfx -p raster -p compositor_paint -p compositor -p viz -p protocol -p renderer` 全過（compositor 150）；`cargo clippy -p gfx -p raster -p compositor_paint -p compositor -p viz -p renderer --all-targets -- -D warnings`；`sanity.py` 的 numerics、docs、boundary、deps、tests、unsafe、spans；`python3 scripts/test.py reftest`（152，0 個非預期的結果）；`python3 scripts/test.py scenarios`（99 次，0 失敗）。
- **第 1 段做完時**：`cargo test --workspace --no-fail-fast` 5183 通過、0 失敗、1 忽略；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`。
- **第 1 段的驗收**：`python3 scripts/test.py scenarios --window`（Wayland，75 次，0 失敗；`pipe --window` 通過），看過 `target/automation-results/` 的截圖（`canvas`、`rounded`、Browser 的 UI 和以前一樣）。

### 第 2a 段（2026-11-29，Linux）

- **新的測試**：compositor 的 `property_trees::tests::a_wheel_picks_a_turned_container_where_it_is_turned_to`、`a_frame_in_a_turned_container_is_found_where_it_is_turned_to`（`clip_rect` 拿掉了，`a_clip_is_where_its_space_is_and_doesnt_scroll` 改看 `draw_clips`）；paint 的 `hit_test::a_turned_container_layers_wheel_region_is_in_its_content_space`、`child_frames::a_turned_child_frame_is_masked_where_it_isnt_a_rect`、`child_frames::a_turned_box_over_a_child_frame_is_masked`。paint 還不讓轉過的容器成為 layer，測試直接把它標成 layer（`composited` 的參數）。
- **mutation test**（`mutants-2a.toml`，13 個）：第一輪 10 個抓到、3 個沒抓到：
  - 往上乘到移動它的空間時順序反了：測試裡中間只有一個節點，順序沒差，補了平移裡再轉的情況。
  - 轉過的 frame 沒標成不知道：iframe 自己的 clip 也在轉過的空間，光那一條就標了，補了 `a_turned_box_over_a_child_frame_is_masked`（沒有 clip 的盒子）。
  - root 的空間的 rect 沒對應到轉過的移動者的空間（`RegionSpace::root_rect`）：只有 sticky 盒子可能蓋到容器的那些 rect 走這條路，而 sticky 盒子要能成為 layer（`composited_sticky` 也看 `can_be_layer`）才會，第 2a 段轉過的走不到。第 2b 段放寬之後補測試、重跑這一個。
  - 補了測試之後前兩個抓到。抓到的：點用正的矩陣對應、clip 全部包含、clip 在 document 的空間、border box 在內容空間、region 在容器自己的空間、sticky 的 region 和兩種歸屬的空間在 document 的、轉過的移動者照 root 的空間算、root 的空間的 rect 沒移到移動者的空間。
- **跑過的**：`cargo test -p paint -p compositor -p renderer` 全過（paint 281 個整合測試、compositor 152）；`cargo clippy -p paint -p compositor --all-targets -- -D warnings`；`sanity.py` 的 numerics、docs、boundary、deps、tests、unsafe、spans。

### 第 2b 段（2026-11-29，Linux）

- **新的測試**：paint 的 `layerize::a_scroller_turned_or_scaled_is_a_layer`、`a_scroller_in_a_turned_one_is_a_layer_turned_with_it`、`a_sticky_box_in_a_turned_container_is_a_layer_in_its_space`，`hit_test::a_sticky_box_over_a_container_in_a_turned_one_is_in_its_space`（第 2a 段走不到的那一個）；reftest `transforms/scroller-quarter-turn`、`scroller-scaled`、`scroller-turned`（轉 30 度，`fuzzy` 允許邊緣的反鋸齒不同：量到 732 個像素、每個通道最多差 66）、`canvas-turned`；browser 的 `a_turned_container_layer_scrolls_while_script_keeps_the_main_thread_busy`；情境 `demo-turned`（`about:demo` 加了轉過又放大的捲動容器）。
- **改了的測試**：`layerize::scrollers_that_arent_only_translated_stay_painted` 改成 `scrollers_under_an_effect_or_a_path_clip_stay_painted`（縮放的會成為 layer 了），canvas 的改成 `a_canvas_under_opacity_or_flattened_is_painted_into_the_page`，轉過、縮放的移到成為 layer 的那一半；hit test 的 `assert_compositor_agrees` 照矩陣模擬 compositor（點逆對應過去、clip 一個一個比、用 `picked_box`）；`the_region_in_a_container_that_is_a_layer_moves_with_it` 的轉過的容器加上 opacity，讓它照舊不成為 layer；compositor 的 `draw_clips` 改成收 layer 的節點和原點。
- **找到的問題**：放大十倍的捲動容器成為 layer 之後，`the_region_covers_a_scaled_containers_rounded_clip` 在 border box 外 0.2 px 的地方 main thread 找到它、compositor 找不到：overflow clip 是 padding box 的每一邊取整數，放大之後超出 border box 好幾個 px。改成 compositor 用 border box 和 overflow clip 的聯集找容器（`ScrollNode::picked_box`）。
- **mutation test**（`mutants-2b.toml`，9 個）：第一輪 8 個抓到、1 個沒抓到：轉過的空間畫的東西沒對應進去（`painted_rect`）只在轉過的容器裡的 sticky 盒子用到，補了 `a_sticky_box_in_a_turned_container_is_a_layer_in_its_space`，之後抓到。抓到的：壓扁的成為 layer、轉過的圓角畫得出、layer 的軸上的 clip 畫不出、兩個軸都不是的 clip 畫得出、只用 border box 找容器、compositor 的節點只平移（端對端測試抓到）、clip 往上找的方向反了、clip 沒從 layer 的原點算。第 2a 段的 `mutants-2a.toml` 那一個（root 的空間的 rect 沒對應到轉過的移動者的空間）在這一段重跑，抓到；它的「往上乘的順序」那一條隨 `to_ancestor` 搬到 paint 的 `property_trees.rs`。
- **比例一直在變的成本**（已決定的事項第 9 條）：臨時的 compositor 測試（沒有留下），256 的 tile、2x、1280×800，顯示 300×300 的容器的 `scale` 每個 frame 加 0.01，數後面九個 frame 重新 raster 的 tile：內容 300×300 時成為 layer 和畫進頁面都是 81 個；內容 300×3000 時成為 layer 459 個、畫進頁面 81 個。
- **WPT**：`python3 scripts/test.py wpt css/css-transforms css/css-overflow css/cssom-view html/canvas`（2089 個測試、10628 個 check）只有一個非預期的結果：`css/css-transforms/scale/svg-scale-016.html` 變成通過（連續三次）。它是 SVG、不經過 layer，原本預期失敗是右邊緣在 199.9995、反鋸齒不同；推測是第 1b 段的 tile 邊框讓下面那排 tile 的 raster 原點從 256 變成 254，vello 照它的 4 像素的條切的位置跟著變，邊緣的覆蓋率差了一點。拿掉了它的 `.ini`。
- **跑過的**：`python3 scripts/test.py reftest`（152，0 個非預期的結果；加了 `transforms/` 的四個之後 16 個也是）；`cargo test -p paint -p compositor -p renderer`、`cargo clippy -p paint -p compositor --all-targets -- -D warnings`。
- **第 2 段做完時**：`cargo test --workspace --no-fail-fast` 第一次 5190 通過、3 失敗：`browser` 的 `navigation::links::scrolling_a_container_layer_rasters_nothing_again` 和 `renderer` 的 `frame_view::tests::a_canvas_layer_takes_its_new_snapshot_without_a_paint` 拿縮放當不成為 layer 的例子（改用 opacity，縮放的那一組改成成為 layer、捲動不重新 raster），改了之後 `cargo test -p renderer -p browser` 全過；`shell` 的 `devtools_log::a_new_window_a_click_doesnt_open_is_logged_at_the_document` 是 RFC 0132 記下的時序問題（`load()` 之後沒等第一個 frame 就送點擊，整個 workspace 一起跑、GPU 初始化慢時點擊落空），單獨跑三次都通過。`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 的 numerics、docs、boundary、deps、tests、unsafe、spans。
- **第 2 段的驗收**：`python3 scripts/test.py scenarios`（100 次，0 失敗）、`python3 scripts/test.py scenarios --window`（Wayland，76 次，0 失敗；`pipe --window` 通過），看過 `demo-turned` 的截圖（轉過的捲動容器邊緣平滑，捲過的列裁在它轉過的框裡）。


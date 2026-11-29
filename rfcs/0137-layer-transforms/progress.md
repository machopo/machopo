# RFC 0137 的進度：compositor 和 Viz 的 2D 矩陣

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-29。完成：2026-11-29，Linux（Fedora 45，x86_64，AMD Radeon 890M，Vulkan；四段都在這台上做和驗，`viz` 的像素測試也用 CPU 的 adapter（`MACHOPO_GPU_ADAPTER=cpu`，CI 的）跑過）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. protocol 和 Viz 會畫帶矩陣的 quad（`gfx` 的方法、`SharedQuadState` 的 `quad_to_target_transform` 和 `quad_layer_rect`、aggregator 接起矩陣、`WgpuRenderer` 的齊次座標、取樣和 per-edge AA） | 做完 | 2026-11-29 |
| 1b. compositor 的矩陣、raster 比例、tile 的邊框和 clip（`TransformNode` 的矩陣和 `to_document`、quad 在 content 空間、二維的理想 raster 比例和 `raster` 的參數、tile 的 border texel、clip 的分類和裁 quad、可見範圍和 interest rect 反向對應） | 做完 | 2026-11-29 |
| 2a. 輸入照矩陣算（compositor thread 的 hit test 和 frame 歸屬、paint 的 hit test region 和歸屬的 rect） | 做完 | 2026-11-29 |
| 2b. 轉過、縮放的捲動容器和 canvas 成為 layer（`can_be_layer`、`compositing.rs` 照抄矩陣、`picked_box`、`painted_rect`、reftest、WPT、端對端、情境、量比例一直在變的成本） | 做完 | 2026-11-29 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| `gfx` | `Transform` 的 `preserves_2d_axis_alignment`（縮放、平移、四分之一圈保持；其他的轉和 skew 不保持）、`is_invertible`（壓扁、無限大、NaN 不可逆）、`map_vector`（不含平移） | `cargo test -p gfx --lib -- axis_alignment invertible transform_then` |
| `gfx` | `Vector2dF`、`scale_components_2d`（轉了也是兩軸的長度）、`RRectF::map`（縮放、翻轉、四分之一圈時角跟著，其他的轉不行） | `cargo test -p gfx --lib -- scale_components rounded_rect` |
| protocol | `CompositorFrame::check` 不檢查矩陣（NaN、無限大、不可逆的都不是壞訊息） | `cargo test -p protocol --lib -- viz::tests::odd_coordinates_can_be_right` |
| Viz | 照矩陣算 quad 的角：只平移到整數像素的不反鋸齒；layer 的外邊往外推輸出的半個像素、到邊的距離從 -0.5 開始（轉過、不等比例縮放都是）；tile 在 layer 裡面的邊不推、不反鋸齒；不可逆的不畫；雙線性只在只平移到整數像素、和來源一樣大時降成最近點 | `cargo test -p viz --lib -- wgpu_renderer::tests` |
| Viz | 畫出來的：轉過的 quad 和它的 texture 在矩陣放的地方；轉過的 layer 的邊反鋸齒（沒有 `quad_layer_rect` 時不）；平移半個像素的 layer 的邊的像素蓋一半；轉過的 layer 的兩個 tile 之間沒有縫；矩陣不可逆的不畫、下一個照畫 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests`（GPU；`MACHOPO_GPU_ADAPTER=cpu` 時 CPU 的 adapter） |
| Viz | aggregator：嵌入的 surface 的 quad 的矩陣接在嵌入它的 quad 的矩陣和位置之後，`rect` 留在自己的空間，`quad_layer_rect` 跟著，clip 對應過去 | `cargo test -p viz --lib -- surface_aggregator::` |
| raster | `raster` 和 `compositor_paint` 的比例是兩軸的：拉伸只在那一軸、tile 找得到它畫的 op；單色的判斷照兩軸的比例 | `cargo test -p raster --lib -- a_scale_along_each_axis`、`cargo test -p compositor_paint --lib -- a_tile_is_of_one_color_at_a_scale` |
| compositor | property tree：矩陣接在 parent 的之後、捲動接在節點的矩陣之後；只平移的一串照開始時的順序加；clip 照誰的軸分類（document 的 scissor、layer 的裁 quad、四分之一圈也是 document 的、縮放的圓角） | `cargo test -p compositor --lib -- property_trees::tests::a_nodes_space property_trees::tests::a_clip_is_drawn` |
| compositor | 畫 frame：轉過的 layer 的 quad 在 content 空間、矩陣、`quad_layer_rect`；縮放的照兩軸的比例 raster；raster 比例的上下限；壓扁的不畫、不建 tile；轉過的長 layer 只有 viewport 附近的 tile；轉過的 damage；tile 的 border 是鄰居的像素、碰到 border 的 invalidation 兩個 tile 都重新 raster；轉過的捲動容器的 clip 裁掉 quad 和 layer rect、捲動時跟著 | `cargo test -p compositor --lib -- layer_tree_host_impl::tests::a_turned layer_tree_host_impl::tests::a_scaled layer_tree_host_impl::tests::a_layers_raster_scale layer_tree_host_impl::tests::a_layer_scaled_to_nothing layer_tree_host_impl::tests::a_tiles_border` |
| compositor | 滾輪找轉過的容器：在它轉過的 border box 裡（不是外接矩形），region 在它的內容空間、跟著捲動；壓扁的找不到；frame 歸屬的 rect 一樣 | `cargo test -p compositor --lib -- property_trees::tests::a_wheel_picks_a_turned property_trees::tests::a_frame_in_a_turned` |
| paint | 縮放、轉過、skew 的捲動容器和 canvas 成為 layer，壓扁的、轉過又有圓角的、裡外轉的角度不同的、有 opacity 的不成為；轉過的容器裡的 sticky 盒子的 layer 在它自己的空間 | `cargo test -p paint --test it -- layerize::` |
| paint | region 在轉過的容器的內容空間：同方向的是精確的矩形，再轉 90 度的也是，平移裡再轉的照順序，轉 45 度的取外接矩形；轉過的 iframe 和蓋在它上面的轉過的盒子的歸屬標成不知道，轉 90 度的照舊知道；轉過的容器裡蓋到別的容器的 sticky 盒子 | `cargo test -p paint --test it -- a_turned a_sticky_box_over_a_container_in_a_turned_one` |
| paint | 放大的容器的內容超出 border box 的那一圈，compositor 照樣找到它（和 main thread 一樣） | `cargo test -p paint --test it -- hit_test::the_region_covers_a_scaled_containers_rounded_clip` |
| 畫面 | tile 加了邊框、quad 改在 content 空間之後，只平移的頁面畫面不變（對齊像素、取最近點） | `python3 scripts/test.py reftest`、`python3 scripts/test.py scenarios` |
| 畫面 | 成為 layer 的轉過、縮放的捲動容器和 canvas 畫出來和直接畫的一樣（轉 90 度、放大的完全一樣；轉 30 度的只差邊緣的反鋸齒） | `python3 scripts/test.py reftest transforms/` |
| 畫面 | WPT 的 transform、overflow、cssom-view、canvas 沒有退步 | `python3 scripts/test.py wpt css/css-transforms css/css-overflow css/cssom-view html/canvas` |
| 捲動 | main thread 忙的時候滾輪照樣捲轉了 90 度的容器（照它自己的方向），之後點到轉進畫面的連結；縮放的容器捲動不重新 raster，有 opacity 的重新 raster；轉過的 canvas 換快照不重新 paint，有 opacity 的重新 paint | `cargo test -p browser --test it -- a_turned_container_layer_scrolls scrolling_a_container_layer_rasters_nothing_again`、`cargo test -p renderer --lib -- a_canvas_layer_takes_its_new_snapshot` |
| 視窗 | `about:demo` 的轉過又放大的捲動容器，main thread 忙的時候照樣捲，之後點到捲進來的那一列 | `python3 scripts/test.py scenarios demo-turned`（`--window` 在真的視窗裡） |

## 做過的檢查

- **Chromium 的程式**（每一條決定前讀的，理由在 README 的「已決定的事項」）：cc 的 `PictureLayerTiling`（`kBorderTexels`）、`PictureLayerImpl::UpdateIdealScales`、`LayerImpl::GetIdealContentsScale`、`GetPreferredRasterScale`、`ShouldAdjustRasterScale`；SkiaRenderer 的 `GetRectilinearEdgeFlags`、Skia 的 `FilterAndMipmapHaveNoEffect`；Blink 的 `PropertyTreeManager::SyntheticEffectType`、`ShaderBasedRRect`；cc 的 `InputHandler::ScrollSingleNode`（改正了原本「滾輪的位移換算到容器的方向」的寫法）、`LayerTreeImpl::PointHitsRect`、`PointHitsRegion`、`FindFrameElementIdAtPoint`、`TransformTree::CombineTransformsBetween`。
- **新的測試**（每一條在上面的驗收表）：
  - 1a：`gfx` 3 個，`viz` 的 `wgpu_renderer::tests` 6 個、`drawing_tests` 5 個、aggregator 1 個，`protocol` 的 `odd_coordinates_can_be_right` 加上矩陣。aggregator 的測試的 `quads` 改成回傳 quad 畫在哪裡。
  - 1b：`gfx` 2 個、`raster` 1 個、`compositor_paint` 1 個，compositor 的 `property_trees::tests` 2 個、`layer_tree_host_impl::tests` 12 個。
  - 2a：compositor 2 個，paint 3 個（paint 還不讓轉過的容器成為 layer，測試直接標成 layer）。
  - 2b：paint 4 個，reftest 4 份（`tests/reftests/transforms/`；轉 30 度的那份 `fuzzy` 允許邊緣的反鋸齒不同：量到 732 個像素、每個通道最多差 66），browser 1 個，情境 `demo-turned`。
- **改了的測試**：
  - tile 有了邊框，64 的 tile 相隔 62：記憶體和 tile 數的測試把 layer 和 viewport 改成合乎新格子的大小（250 寬的 layer 四個 tile、249×124 的 viewport 兩排），其他的照新的格子改數字；單色的 tile 旁邊的 tile 也碰到填色，照樣 raster。
  - quad 在 content 空間：看位置的測試改用 `drawn_at`（照矩陣對應過去），看「被 clip 的 quad」的改看 `clip_rect`；tile 的 quad 要雙線性，看 `nearest_neighbor` 的改看矩陣是不是整數的平移。
  - 拿縮放當「不成為 layer」的例子的（paint 的 layerize、browser 的 `scrolling_a_container_layer_rasters_nothing_again`、renderer 的 `a_canvas_layer_takes_its_new_snapshot_without_a_paint`、`the_region_in_a_container_that_is_a_layer_moves_with_it`）改用 opacity；hit test 的 `assert_compositor_agrees` 照矩陣模擬 compositor。
- **mutation test**（85 個，最後都抓到）：
  - 1a（`mutants-1a.toml`，25 個）：寫 spec 時發現抓不到「x 的距離用錯的邊」（轉過和縮放的都是等比例的）和 shader 的覆蓋率差半個像素，補了不等比例縮放和半個像素的像素測試。拿掉「降成最近點」的判斷畫出來的一樣，記在 `docs/test-gaps.md` 的「等價、不用處理的 mutation」。
  - 1b（`mutants-1b.toml`，38 個）：第一輪 4 個沒抓到，都補了測試：平移的 clip 沒移（測試的 clip 都在沒平移的空間）、只平移的 layer 沒對齊像素（原本沒有 layer 本身在小數位置的測試）、tile 照 bounds 算記憶體（bounds 和 texel 只差一點）、texture layer 的 content 在 1x（測試都在 1x）。
  - 2a（`mutants-2a.toml`，13 個）：第一輪 3 個沒抓到：往上乘的順序反了（中間只有一個節點）、轉過的 frame 沒標成不知道（iframe 自己的 clip 就標了）各補了測試；root 的空間的 rect 沒對應到轉過的移動者的空間，第 2a 段走不到（要 sticky 盒子在轉過的容器裡成為 layer），第 2b 段補了測試、重跑抓到。
  - 2b（`mutants-2b.toml`，9 個）：第一輪 1 個沒抓到：`painted_rect` 在轉過的空間的對應只在轉過的容器裡的 sticky 盒子用到，補了測試。「compositor 的節點只平移」由端對端測試抓到。
- **找到的問題**：
  - `map_rect` 對只平移的矩形算 `(x + w + e) - (x + e)`，浮點數可能差一點，scissor 少一個像素：compositor 只平移時照舊用加法移動矩形。Viz 的 aggregator 試過同樣的寫法，但之後和嵌入的 clip 的 `intersect` 又帶回誤差，改回來：開始前就是這樣（嵌入的位置是整數像素，子 surface 的 clip 有小數時才可能差一點），沒有在這份處理，記進 `docs/limitations.md` 的「Viz、GPU 和記憶體」。
  - 判斷「clip 和 layer 互相軸對齊」原本用逆矩陣，浮點誤差讓 paint 和 compositor 可能判斷得不同（compositor 的 debug build 會停下來），兩邊都改成從 layer 往上乘到 clip（README 的「詳細設計」的 paint）。
  - 放大十倍的捲動容器成為 layer 之後，border box 外 0.2 px 的地方 main thread 找到它、compositor 找不到：overflow clip 是 padding box 的每一邊取整數，改成用 border box 和 overflow clip 的聯集（`ScrollNode::picked_box`）。
  - 寫測試時的錯誤（不是程式的）：sticky 蓋到容器的測試頁有一個 spacer，讓裡面的容器先算成被蓋住，拿掉了 spacer。
- **比例一直在變的成本**（已決定的事項第 9 條）：臨時的 compositor 測試（沒有留下），256 的 tile、2x、1280×800，顯示 300×300 的容器的 `scale` 每個 frame 加 0.01，數後面九個 frame 重新 raster 的 tile：內容 300×300 時成為 layer 和畫進頁面都是 81 個；內容 300×3000 時成為 layer 459 個、畫進頁面 81 個。
- **WPT**：`css/css-transforms css/css-overflow css/cssom-view html/canvas`（2089 個測試、10628 個 check）只有 `css/css-transforms/scale/svg-scale-016.html` 變成通過（連續三次），拿掉了它的 `.ini`。它是 SVG、不經過 layer，原本是右邊緣在 199.9995、反鋸齒不同；推測是 tile 邊框讓下面那排 tile 的 raster 原點從 256 變成 254，vello 的 4 像素的條切的位置跟著變。WPT 沒有捲動過的轉過、縮放的捲動容器，所以寫了 reftest。
- **視窗**：改了 `WgpuRenderer`：第 1a 段、第 1 段、第 2 段做完時各跑一次 `python3 scripts/test.py scenarios --window`（Wayland，75、75、76 次，0 失敗；`pipe --window` 通過），看過 `target/automation-results/` 的截圖（`canvas`、`rounded`、Browser 的 UI 和以前一樣；`demo-turned` 的轉過的捲動容器邊緣平滑，捲過的列裁在它轉過的框裡）。
- **不穩定的測試**：`shell` 的 `devtools_log::a_new_window_a_click_doesnt_open_is_logged_at_the_document` 在第 2 段做完時的整個 workspace 裡失敗一次（等 `Log.entryAdded` 30 秒沒來），單獨跑三次都通過：RFC 0132 記下的時序問題（`load()` 之後沒等第一個 frame 就送點擊，GPU 初始化慢時點擊落空），和這份無關。
- **量測工具的測試**：沒有跑。這份沒有改 renderer 的啟動、trace、`base::census` 或 CDP 的方法。
- **跑過的**：
  - 每一段：改到的 crate 的測試（1a：`gfx` 25，`protocol` 20 + 13，`viz` 73，`compositor` 137；1b：compositor 150；2a：paint 281 個整合測試、compositor 152）、clippy、`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs；`python3 scripts/test.py reftest`（152，每一段 0 個非預期的結果）；`python3 scripts/test.py scenarios`（99、99、100 次，0 失敗）。
  - 第 1 段做完時：`cargo test --workspace --no-fail-fast` 5183 通過、0 失敗、1 忽略；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`。
  - 第 2 段做完時：`cargo test --workspace --no-fail-fast` 5190 通過、3 失敗（上面「改了的測試」的兩個和「不穩定的測試」的一個），改了之後 `cargo test -p renderer -p browser` 全過。
  - 完成時（2026-11-29，`rust-toolchain.toml` 的 1.99.0）：`cargo build`；`cargo test --workspace --no-fail-fast` 5193 通過、0 失敗、1 忽略（`bindings` 的 `gc_platform` 的兩個 panic 是測試自己要的）；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 的 numerics、docs、boundary、deps、tests、unsafe、spans。

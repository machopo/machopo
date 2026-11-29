# RFC 0137 的進度：compositor 和 Viz 的 2D 矩陣

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-29。Linux（Fedora，x86_64，AMD Radeon 890M，Vulkan）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. protocol 和 Viz 會畫帶矩陣的 quad（`gfx` 的方法、`SharedQuadState` 的 `quad_to_target_transform` 和 `quad_layer_rect`、aggregator 接起矩陣、`WgpuRenderer` 的齊次座標、取樣和 per-edge AA） | 做完 | 2026-11-29 |
| 1b. compositor 的矩陣、raster 比例、tile 的邊框和 clip | 未開始 | |
| 2. 轉過、縮放的捲動容器和 canvas 成為 layer | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `gfx::Transform` 的 `preserves_2d_axis_alignment`（縮放、平移、四分之一圈保持；其他的轉和 skew 不保持）、`is_invertible`（壓扁、無限大、NaN 不可逆）、`map_vector`（不含平移） | `cargo test -p gfx --lib -- axis_alignment invertible transform_then` |
| Viz 照矩陣算 quad 的角：只平移到整數像素的不反鋸齒；layer 的外邊往外推輸出的半個像素、到邊的距離從 -0.5 開始（轉過、不等比例縮放都是）；tile 在 layer 裡面的邊不推、不反鋸齒；不可逆的不畫；雙線性只在只平移到整數像素、和來源一樣大時降成最近點 | `cargo test -p viz --lib -- wgpu_renderer::tests` |
| 畫出來的：轉過的 quad 和它的 texture 在矩陣放的地方；轉過的 layer 的邊反鋸齒（沒有 `quad_layer_rect` 時不）；平移半個像素的 layer 的邊的像素蓋一半；轉過的 layer 的兩個 tile 之間沒有縫；矩陣不可逆的不畫、下一個照畫 | `cargo test -p viz --lib -- wgpu_renderer::drawing_tests`（GPU；`MACHOPO_GPU_ADAPTER=cpu` 時 CPU 的 adapter） |
| aggregator：嵌入的 surface 的 quad 的矩陣接在嵌入它的 quad 的矩陣和位置之後，`rect` 留在自己的空間，`quad_layer_rect` 跟著，clip 對應過去 | `cargo test -p viz --lib -- surface_aggregator::` |
| `CompositorFrame::check` 不檢查矩陣（NaN、無限大、不可逆的都不是壞訊息） | `cargo test -p protocol --lib -- viz::tests::odd_coordinates_can_be_right` |
| compositor 照舊送 identity：畫面不變 | `python3 scripts/test.py reftest` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1a 段（2026-11-29，Linux）

- **新的測試**：`gfx` 的 `axis_alignment_is_kept_by_scales_and_quarter_turns`、`what_flattens_or_isnt_finite_isnt_invertible`，`transform_then_applies_the_inner_first` 加上 `map_vector`；`viz` 的 `wgpu_renderer::tests` 6 個（角、外推、tile 的內邊、不等比例縮放、不可逆、取樣的判斷）、`wgpu_renderer::drawing_tests` 5 個（位置和 texture 的方向、反鋸齒、半個像素的覆蓋、tile 之間沒有縫、不可逆的不畫）、`surface_aggregator::tests::an_embedded_surfaces_quads_keep_their_matrices_after_its_quads`；`protocol` 的 `odd_coordinates_can_be_right` 加上矩陣和 `quad_layer_rect`。aggregator 的測試的 `quads` 改成回傳 quad 畫在哪裡（`rect` 照矩陣對應過去）。
- **mutation test**（`mutants-1a.toml`，25 個，全部抓到）：`gfx` 的軸對齊（四分之一圈、skew）、可逆（無限大）、`map_vector`（加上平移）；`WgpuRenderer` 的不可逆的照畫、轉過的當成只平移、平移半個像素當成整數、tile 的內邊反鋸齒（左邊一個、全部一個：`a_turned_layers_tiles_meet_without_a_seam` 抓到）、邊不往外推、x 的距離用錯的邊、左邊的距離反向、沒反鋸齒的邊也有距離、外推的 texture 座標沒照 texture 縮放、邊上的像素沒蓋一半（`a_layer_moved_by_part_of_a_pixel_covers_the_pixels_it_crosses_in_part`）、shader 只看左、上兩個邊、拉伸的 texture 一律最近點、大小不同的當成 1:1、頂點的 w 不是 1；aggregator 的矩陣沒接、沒移到 quad 的位置、clip 沒對應、surface 的 clip 不在 quad 畫的地方、丟掉 `quad_layer_rect`、圓角的 clip 沒移。寫 spec 時發現原本的測試抓不到「x 的距離用錯的邊」（轉過和縮放的都是等比例的）和 shader 的覆蓋率差半個像素，補了 `a_stretched_quads_edges_go_out_half_a_pixel_each_way` 和半個像素的像素測試。拿掉「降成最近點」的判斷（一律雙線性）畫出來的一樣，沒有放進 spec，記在 `docs/test-gaps.md` 的「等價、不用處理的 mutation」。
- **跑過的**：`cargo test -p gfx -p protocol -p viz -p compositor` 全過（`gfx` 25，`protocol` 20 + 13，`viz` 73，`compositor` 137）；`viz` 的 `drawing_tests` 也在 `MACHOPO_GPU_ADAPTER=cpu` 跑過（30）；`cargo clippy -p gfx -p protocol -p viz -p compositor --all-targets -- -D warnings`；`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs；`python3 scripts/test.py reftest`（152，0 個非預期的結果）。
- **視窗**：改了 `WgpuRenderer`（視窗那一層）：`python3 scripts/test.py scenarios`（99 次，0 失敗）、`python3 scripts/test.py scenarios --window`（Wayland，75 次，0 失敗；`pipe --window` 通過），看過 `target/automation-results/` 的截圖（`rounded` 的圓角捲動容器、Browser 的 UI 和以前一樣）。

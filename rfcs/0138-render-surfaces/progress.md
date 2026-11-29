# RFC 0138 的進度：compositor 的 render surface 和 Viz 的多個 render pass

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-29。Linux（Fedora 45，x86_64，AMD Radeon 890M，Vulkan）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a. protocol 和 `WgpuRenderer` 會畫多個 render pass（`Material::RenderPass`、`check` 的 id 和參照、非 root 的 pass 的 texture、render pass 的 quad 的矩陣、clip、圓角、opacity、反鋸齒） | 做完 | 2026-11-29 |
| 1b. aggregator 保留子 surface 的 pass、合併或不合併 root pass（分頁的圓角、轉過的嵌入）、每個 client 的上限 | 做完 | 2026-11-29 |
| 2. compositor 的 effect tree 和 render surface（opacity、兩層以上的圓角、不軸對齊的 clip、fixed 盒子）、量上限的 k | | |
| 3. filter（Viz 的 color matrix、blur、陰影） | | |
| 4. `clip-path` 和不在 document 的軸上的圓角（mask layer、`DstIn`） | | |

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


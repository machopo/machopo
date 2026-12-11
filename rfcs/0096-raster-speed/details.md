# RFC 0096 的細節：tile 的 raster 的速度

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

前四節是 2026-11-11 在 Windows 11、i9-13900K（8 個效能核心加 16 個節能核心，32 個邏輯 CPU）、Radeon RX 7900 XTX 上量的，machopo 是 `6dda0d5` 的 `perf` profile。量測用的腳本是臨時的，沒有進 repo；要重做時照下面寫的做法。最後一節「2026-12-11 重量」是否決之前在 Linux 上重量的。

## 取樣：`PrepareTiles` 裡是什麼

做法：`bench.py raster` 的每一頁（捲動加改視窗大小，headless、scale 2、一條 raster thread）包在 `samply record` 裡跑（`scripts/bench/common.py` 的 `samply_sampler`，1000 Hz、ETW），讀 `Compositor` thread 的樣本（`speedometer.py` 的 `read_samples`），只看堆疊裡有 `prepare_tiles` 的；下面是每個函式（連同它呼叫的）佔那些樣本的比例。一頁一次。

| 函式 | SQLite | Gutenberg | NewsSite-Next |
| --- | --- | --- | --- |
| `raster::vello_backend::Player::draw_glyphs` | 67.0% | 51.5% | 23.3% |
| `vello_cpu::RenderContext::fill_path`（幾乎都在 `draw_glyphs` 底下） | 57.8% | 44.2% | 20.5% |
| `vello_common::strip_generator::StripGenerator::generate_with_clip` | 45.5% | 34.2% | 16.7% |
| `vello_common::strip::render` | 18.7% | 16.7% | 7.6% |
| `vello_common::tile::Tiles::make_tiles_analytic_aa`（含排序） | 17.3% | 11.7% | 5.5% |
| `vello_common::flatten::fill` | 10.7% | 9.1% | 3.5% |
| `core::slice::sort` 的 quicksort | 8.3% | 5.4% | 3.0% |
| `vello_cpu::RenderContext::render_with` | 14.0% | 30.9% | 45.7% |
| `vello_cpu::fine::Fine::paint_fill` | 5.3% | 24.0% | 34.4% |
| `viz` 的 `create_shared_image` | 14.7% | 11.1% | 18.7% |
| `wgpu` 的 `write_texture` | 10.1% | 8.4% | 10.9% |
| glifo 的外框線快取、skrifa 讀外框線 | 約 3% | 約 2% | 不到 1% |

- 樣本的總量：compositor thread 的 CPU 時間 675 ms、1053 ms、1338 ms，其中 `prepare_tiles` 底下 623 ms、952 ms、1213 ms（92%、90%、91%）。
- 自己的時間最多的是 `fearless_simd` 的 `vectorize_avx2`（45% 到 56%）：那是 Vello 的 SIMD 分派的外殼，攤平、strip 和填色都 inline 在裡面，分不出來；上面用連同呼叫的比例。
- `PrepareTiles` 裡 `draw_glyphs` 以外的 `Player::draw` 只有 1% 到 2%：形狀和圖片在建場景時幾乎不花時間（它們的成本在 render）。

## 大小核

做法：`bench.py raster` 的 `run_page` 起了 machopo 之後用 `SetProcessAffinityMask` 設它的 affinity（`0xffff` 是前 16 個邏輯 CPU，這顆 CPU 上是 8 個效能核心的兩條 thread；`0xffff0000` 是 16 個節能核心），SQLite 的那一頁，改視窗大小的階段。

| affinity | 每個 tile 的 `PrepareTiles`（µs，三次） | 每個 tile 的 playback（µs） |
| --- | --- | --- |
| 不設 | 127、125、127 | 123、121、124 |
| 效能核心 | 125、123、125 | 121、120、122 |
| 節能核心 | 213、214、214 | 195、197、197 |

- 這一輪不設時落在效能核心上。同一天稍早，同一個執行檔、不設 affinity 連跑幾次是 245 到 277（比只用節能核心還慢，原因沒查：可能加上了別的程式在搶），再早是 127 到 150。
- 之前記的「Gutenberg 的捲動每一輪差很多」「不同的 build 之間 playback 差 -3% 到 +11%」「跑到一半整體變慢」，都可能是這個原因；沒有回頭一一確認。
- 沒有查的：Windows 什麼時候把它排到節能核心（沒有視窗的 process、前景後景、電源模式）；有視窗時是不是一樣。

## 多條 raster thread

做法同上，固定在效能核心上，`--num-raster-threads` 1、2、4、8 輪流跑兩輪，SQLite 改視窗大小。每個 tile 的 `PrepareTiles`（µs，兩次）：1 條 124、127，2 條 70、72，4 條 54、53，8 條 55、51；每個 tile 的 playback：120、122，127、130，169、163，207、194（多條 thread 時每個 tile 自己變慢：搶 cache 和記憶體頻寬，上傳還要輪流拿鎖）。

- 同一天沒有固定核心、機器在慢的那個狀態時也量過三頁（一輪）：每個 tile 的 `PrepareTiles` 對一條 thread 的比，2 條是 0.77 到 0.83，4 條是 0.49 到 0.73（Gutenberg 改大小 0.49、SQLite 0.55、NewsSite-Next 改大小 0.73）。那一輪的絕對值不可靠，只能看方向：圖和色塊多的頁面（render 的比例高）從多條 thread 得到的比文字多的少。
- 沒有量的：固定核心之後的另外兩頁和捲動的階段；記憶體；CPU 的總用量；4 個 CPU 的機器。

## 用字型的 bounding box 過濾 glyph

做法（實驗，量完還原）：`draw_glyphs` 原本把原點在「tile 往外兩倍字級加 stroke 的寬度」以內的 glyph 交給 Vello。實驗多一個條件：字型 `head` 表的 bounding box 放在 glyph 的位置上、經過目前的 matrix 之後要碰到 tile（可變字型、有點陣 glyph 的字型、每個 glyph 自己旋轉的不套用；合成粗體和斜體多留一些）。開關是環境變數，同一個執行檔輪流跑。

- 交給 Vello 的 glyph：Gutenberg 少 17%（400,001 → 330,816）、SQLite 少 20%、NewsSite-Next 少 12%。
- 時間：開和關輪流各兩次，每個 tile 的 `PrepareTiles` 和建場景的時間都在雜訊裡（那幾次機器在慢的狀態，SQLite 是 256、266 對 266、266）。
- `cargo test -p raster` 開著它全部通過（包括 tile 和整塊逐像素比的那個）。
- 字型的 bounding box 很寬（要包住最寬的 glyph），所以少得不多。每個 glyph 自己的範圍會緊很多：照 tile 256、字 32 個 device pixel 估，原本交出去的 glyph 大約一半碰不到 tile。被丟掉的 glyph 在 Vello 裡省下的主要是攤平（佔 `PrepareTiles` 的 9% 到 11% 是全部 glyph 的），所以估計是 5% 上下。沒有做、沒有量。

## 2026-12-11 重量

否決之前重量的，看的是「raster thread 的預設改成多條」那一件：2026-11-11 之後 renderer 預設是自己的 process（RFC 0004），視窗模式改視窗大小時只同步畫可見區、其他的閒置時分批補（RFC 0155），2026-11-11 的數字也只有 Windows 上的一頁。

機器：Fedora 45（Linux 7.3.6）、AMD Ryzen AI 9 HX 370（12 核 24 個邏輯 CPU，大小核：`lscpu` 的最高頻率 5.16 GHz 的 8 個邏輯 CPU、3.29 GHz 的 16 個）、Radeon 890M（Vulkan），接電源；machopo 是 `main` 的 `9b13322a` 的 `perf` profile，style 照它的預設（這台是 4 條）。`bench.py` 在 Linux 上把瀏覽器固定在最高頻率的核心（`on_browser_cpus`），下面每一次都是。

### headless

`bench.py raster --raster-threads N --name tN-R`（headless、scale 2），N 是 1、2、4，照 1、2、4、1、2、4 的順序各跑兩次。原始結果在當時的 `target/bench/raster/`（`cargo clean` 會清掉）。

| 頁面、階段 | 1 條 | 2 條 | 4 條 |
| --- | --- | --- | --- |
| Gutenberg 改大小：`PrepareTiles` 合計（ms，兩次） | 379.3、382.7 | 240.5、241.4 | 162.3、161.1 |
| 　平均、最長（ms） | 4.7、6.9／4.8、6.4 | 3.0、6.1／3.0、6.9 | 2.0、3.4／2.0、3.0 |
| SQLite 改大小：合計 | 669.0、653.3 | 376.0、387.3 | 261.5、264.2 |
| 　平均、最長 | 8.4、16.4／8.2、16.0 | 4.7、12.4／4.8、12.1 | 3.3、7.1／3.3、7.6 |
| NewsSite-Next 改大小：合計 | 605.4、628.6 | 406.3、410.2 | 298.0、295.9 |
| 　平均、最長 | 7.6、10.8／7.9、13.6 | 5.1、9.6／5.1、8.8 | 3.7、5.7／3.7、7.2 |
| Gutenberg 捲動：合計 | 61.2、57.8 | 51.1、59.7 | 47.7、49.8 |
| NewsSite-Next 捲動：合計 | 8.6、7.6 | 8.5、8.3 | 8.2、8.9 |

- 每一輪畫的 tile 數三種一樣（Gutenberg 改大小 3549 個、SQLite 4298、NewsSite-Next 7048）。
- 建場景加 render 的合計（所有 raster thread 的 CPU 時間）：2 條多 8% 到 28%，4 條多 40% 到 74%（搶 cache 和記憶體頻寬）。
- renderer 的 main frame 合計：2 條多 4% 到 12%，4 條多 8% 到 25%（main thread 和 raster thread 搶核心）。
- SQLite 改大小時 frame 到畫面的 95 百分位：1 條 38.6 ms（兩次一樣），2 條 0.19、0.21，4 條 0.35、0.39。
- SQLite 的捲動階段 120 次滾輪只有 4 次更新、沒有 raster：那一頁在這個工具裡沒有真的捲動，原因沒查。

### 真的視窗

`bench.py raster --window --raster-threads N --name wN-R`（Wayland 上的真的視窗，scale 是螢幕的），照 1、2、4、1、2、4 各跑兩次。視窗模式改大小時只同步畫可見區，每一輪畫的 tile 比 headless 少一半上下，而且每一次不完全一樣（改大小的事件和 frame 對齊的方式）。

| 頁面（改大小） | 1 條 | 2 條 | 4 條 |
| --- | --- | --- | --- |
| Gutenberg：平均、最長（ms，兩次） | 3.6、5.4／3.6、5.3 | 2.1、2.8／2.2、3.7 | 1.4、1.9／1.5、2.1 |
| SQLite | 6.7、9.3／6.7、9.1 | 3.8、6.2／3.8、5.4 | 2.4、4.1／2.5、3.9 |
| NewsSite-Next | 5.3、8.6／5.5、9.3 | 4.1、8.1／3.2、5.7 | 2.2、3.5／2.4、4.0 |

- 每個 tile 的建場景加 render（CPU）：2 條多 9% 到 24%，4 條多 30% 到 44%。
- frame 從 compositor 送出到上畫面的中位數：NewsSite-Next 1 條是 16.64、16.06 ms（晚一拍），2 條 0.39、0.13，4 條 0.15、0.20；Gutenberg 三種都是 16.3 到 16.8（它慢在 main thread 的 frame，不在 raster）；SQLite 三種都是 0.1 上下，95 百分位 1 條 8.28、7.89，2 條 5.05、5.14，4 條 4.06、0.38。
- 捲動：Gutenberg 的合計 1 條 34.1、35.4 ms，2 條 24.7、22.2，4 條 18.1、21.3，每一輪平均都是 0.1 ms；NewsSite-Next 三種都是 5 ms 上下。

### 記憶體的峰值

臨時的腳本（沒有進 repo）：照 `bench.py raster` 的步驟（headless、scale 2、捲動再改大小，不錄 trace：trace 的緩衝區會算進去），做完時用 `SystemInfo.getProcessInfo` 拿 renderer process 的 pid，讀 Browser 和 renderer 的 `VmHWM`（`scripts/bench/common.py` 的 `memory_by_process`）。每一頁、每種 thread 數兩次。

| renderer process 的峰值（MB，兩次） | 1 條 | 2 條 | 4 條 |
| --- | --- | --- | --- |
| Gutenberg | 161.6、165.1 | 172.1、166.7 | 188.1、190.1 |
| SQLite | 105.1、105.7 | 121.6、124.7 | 154.2、152.6 |
| NewsSite-Next | 176.0、170.4 | 200.7、185.1 | 212.6、220.8 |

- renderer 的 thread 數：1 條時 15、12、15（三頁），每多一條 raster thread 多一條（設成 1 時沒有 pool）。
- Browser 的峰值三種之間沒有一致的方向（166 到 208 MB）：pool 在 renderer 裡。
- 每多一條 raster thread 多 6 到 20 MB（兩次的平均：2 條對 1 條，Gutenberg 6.0、SQLite 17.8、NewsSite-Next 19.7；4 條對 1 條的差除以 3，8.6、16.0、14.5）：每條 thread 自己的 Vello `RenderContext` 和畫 tile 的 buffer（兩者都是 thread-local，`raster` 的 `vello_backend.rs`、`compositor` 的 `layer_tree_host_impl.rs`）。

### 閒置之後的記憶體

同一個臨時的腳本，改大小做完之後讀 renderer 的 `VmRSS`，等 10 秒（沒有任何輸入）再讀一次。1 條和 2 條，每一頁兩次。

| renderer process（MB，兩次） | 1 條：峰值 | 1 條：10 秒後 | 2 條：峰值 | 2 條：10 秒後 |
| --- | --- | --- | --- | --- |
| Gutenberg | 164.6、154.8 | 156.8、151.4 | 174.1、168.2 | 169.8、162.9 |
| SQLite | 105.4、107.5 | 100.4、100.2 | 119.5、127.2 | 115.2、119.2 |
| NewsSite-Next | 176.5、176.1 | 172.6、171.2 | 187.3、183.8 | 186.2、180.6 |

- 閒置之後 2 條比 1 條多 12.2、16.9、11.5 MB（兩次的平均，三頁照上表的順序），和峰值的差差不多：raster thread 的 Vello context 和 tile 的 buffer 是 thread-local，thread 留著它們就留著，pool 建了之後不會拆。
- 改完大小立刻讀和 10 秒後讀幾乎一樣：沒有東西在閒置時放掉。
- pool 在一輪有兩個以上的 tile 要畫時建，一頁第一次畫出來時多半就是（1280 × 800、scale 2 的畫面是幾十個 tile），所以畫過的分頁都有。只有一個 tile 的一輪照舊在 compositor thread 上畫（`layer_tree_host_impl.rs` 的 `jobs.len() > 1`），所以兩條 raster thread 時，畫過的 renderer 裡最多有三份 context：compositor thread 的和兩條 worker 的。


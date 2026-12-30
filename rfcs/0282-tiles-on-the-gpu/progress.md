# RFC 0282 的進度：用 GPU 畫網頁的內容

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-29

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0 升級 Vello，拿掉不再需要的補丁 | ✅ | 2026-12-29 |
| 1 原型（不合併） | ✅ | 2026-12-30 |
| 2 形狀和文字 | ✅ | 2026-12-30 |
| 　2a fork：記錄和執行的兩半，執行的那一半檢查每一個編號和範圍；字的快取滿了騰位子 | ✅ | 2026-12-30 |
| 　2b `raster`：同一份 `Player` 畫給 CPU 和 GPU | ✅ | 2026-12-30 |
| 　2c `protocol` 和 `viz`：「畫這些 tile」的訊息、檢查、在背景編 shader | ✅ | 2026-12-30 |
| 　2d `compositor` 和 `shell`：字的快取、整頁切換、退路、`--gpu-raster` | ✅ | 2026-12-30 |
| 　2e 在真的兩個 process 上重量，第一個畫面不能比現在慢 | ✅ | 2026-12-30 |
| 3 圖片 | ✅ | 2026-12-30 |
| 　3a `raster`：圖片當成 GPU 上的 texture 畫，記著哪些已經送過、滿了丟哪些 | ✅ | 2026-12-30 |
| 　3b `protocol`、`viz` 和 `browser`：送圖片的訊息、照機器決定的上限和帳、把一塊一塊的像素拼成一張 | ✅ | 2026-12-30 |
| 　3c `compositor`：先送圖片再送 tile、已經在 GPU 上的不再解碼 | ✅ | 2026-12-30 |
| 　3d 在真的兩個 process 上重量，整段驗收 | ✅ | 2026-12-30 |
| 4 大的 tile，和剩下的畫法 | ✅ | 2026-12-30 |
| 　4a 用 GPU 畫時 tile 是 2048×512 | ✅ | 2026-12-30 |
| 　4b 只重畫 tile 裡有變的部分 | ✅ | 2026-12-30 |
| 　4c 剩下的畫法：重複貼的漸層和 SVG 背景、有空隙的圖案；確認點陣的字（2b 起就由 GPU 畫） | ✅ | 2026-12-30 |
| 　4d 重量和整段驗收 | ✅ | 2026-12-30 |
| 5 三個平台 | 🚧 | |
| 　5a Linux：GPU 的記憶體、耗電 | ✅ | 2026-12-30 |
| 　5b macOS：照「第 5 段」的清單 | ✅ | 2026-12-31 |
| 　5c Windows：照「第 5 段」的清單 | ⬜ | |
| 　5d 預設打開，整份驗收 | ⬜ | |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| Vello 的 fork | 我們加的每一項都有 fork 自己的測試 | fork 的 `README.machopo.md` 的「Tests」 |
| | 分成兩半畫出來的和原本的一樣；弄壞的資料不會讓執行的一半 panic 或做出 wgpu 不接受的事 | fork 的 `wgpu_remote` 的測試，和 `VELLO_REMOTE=1` 的 `vello_tests` |
| GPU process | renderer 記錄的 tile 畫出來和 CPU 的一樣；資料不對、GPU 畫不出來、換了裝置，都只影響該影響的 process | `cargo test -p viz gpu_raster`、`cargo test -p viz tiles::`，有顯示卡和 `MACHOPO_GPU_ADAPTER=cpu` 各一次 |
| 整個瀏覽器 | GPU process 畫的網頁和 CPU 畫的一樣；shader 編好之後整頁換過去；換了 GPU process 之後又換回來 | `cargo test -p shell gpu_raster`、`cargo test -p compositor gpu_raster` |
| | renderer 亂送也不會讓 GPU process 出事 | `python3 scripts/test.py browser fuzz` 的 `renderer_to_gpu` |
| CPU 的畫法 | 濾鏡、模糊、陰影切成 tile 畫和整塊畫一樣，tile 外面的東西照樣模糊進來 | `cargo test -p raster tiles_have_the_pixels_of_the_whole` |
| | 頁面要多大的濾鏡都不會讓 Vello panic | `cargo test -p raster filters_reach_only_so_far` |
| | 沒有變慢 | `python3 scripts/bench.py raster`，前後的 build 各一次（`--binary`） |

## 做過的檢查

### 第 0 段：升級 Vello

2026-12-29，Linux（Framework 筆電，Ryzen AI 9 HX 370、Radeon 890M，Fedora 45）。

**fork**：跟到上游的 `b14c41d4`（2026-12-21，那天最新的），從我們原本的起點（2026-11-10）過了 59 個 commit。上面有 5 個我們的改動：右邊界的 clip（原本就有）、顏色濾鏡（上游的 PR `#1765`，兩個 commit）、斜的字不用快取（PR `#2155`）、字在快取裡留多久可以設定。兩個 PR 那天都還開著。fork 自己的測試在 lavapipe 上跑：`glifo` 37、`vello_common` 195、`vello_cpu` 104、`vello_gpu` 157 個都過，`vello_tests` 7,157 個過、0 個失敗。

**拿掉的補丁**：顏色濾鏡、好幾個濾鏡一個接一個、濾鏡只看得到 tile 裡的東西、清掉東西的 blend mode 不管 clip。模糊、陰影和濾鏡都不再畫到旁邊，直接是 Vello 的一個圖層；`Player` 因此不用先把圖層裡的指令切出來另外畫。量測裡「只有 CPU 畫得了」的項目也少了濾鏡和模糊兩種。

**跟著升級的字型函式庫**：`skrifa` 0.50、`read-fonts` 0.47、`fontique` 0.14、`harfrust` 0.16，測試用的 `write-fonts` 0.56（Vello 和我們要用同一版的 `skrifa`）。

找到的問題：

- **`fontique` 0.14 把後加入的字型排在前面**（照 `@font-face` 的規則）。Browser 給 renderer 的字型清單是第一個優先，所以同一個樣式有兩個檔案時，會選到另一個（`layout` 的 `served_system_fonts_lay_text_out_as_the_systems_own` 抓到）。改成倒著加入；字型集合（一個檔案有好幾個字型）在它第一個字型的位置整份加入。
- **Vello 照濾鏡伸得到的範圍配置像素**，頁面要多大就多大，邊長超過 65,535 時 panic。我們設上限 2,048 個 device pixel（`docs/render-gaps.md`）：最大的模糊剛好在裡面，離得更遠的 `drop-shadow()` 不畫。
- **`Fill` 樣式的線**：註解說畫成髮絲線，其實前後的 Vello 都不畫寬度 0 的線。沒有地方這樣用，改成直接不畫。

**速度**（一條 thread，512×512 的 tile，scale 2，perf build，兩次的平均，ms）：

| 畫什麼 | 升級前 | 升級後 |
| --- | --- | --- |
| 形狀 | 0.07 | 0.06 |
| 16 行字 | 0.89 | 0.89 |
| `box-shadow`，四個角相同 | 1.43 | 1.25 |
| `box-shadow`，四個角不同，sigma 5 | 28.0 | 2.4 |
| 同上，sigma 20 | 64.9 | 7.8 |
| inset 的陰影 | 27.8 | 2.3 |
| 模糊的字 | 5.6 | 0.57 |
| `blur()`，一個小元素 | 4.1 | 0.43 |
| `blur()`，整個 tile，sigma 3 | 4.1 | 3.1 |
| `blur()`，整個 tile，sigma 20 | 10.6 | 4.7 |
| `drop-shadow()`，一個小元素 | 10.2 | 1.05 |
| `drop-shadow()`，整個 tile | 10.2 | 7.8 |
| `grayscale()`，一個小元素 | 2.6 | 0.18 |
| `grayscale()`，整個 tile | 2.6 | 1.6 |

快的原因：以前每個濾鏡都配一塊和 tile 一樣大的，現在只有內容那麼大。

**整頁**（`bench.py raster`，改大小時每次更新的 `PrepareTiles`，ms，前後交錯各跑兩次）：沒有變慢也沒有變快，這三頁幾乎沒有濾鏡。

| 頁面 | 升級前 | 升級後 |
| --- | --- | --- |
| Gutenberg | 4.7、4.7 | 4.6、4.8 |
| SQLite | 7.6、7.8 | 7.8、7.7 |
| NewsSite-Next | 7.9、7.9 | 7.8、7.8 |

**很多小濾鏡的頁面**（6×6 px、`blur(1px)` 加 `opacity`，每個畫面移動其中一個，headless）：`docs/limitations.md` 原本有一條「有 `filter` 的元素多的時候每個畫面都很慢，原因還沒查」，就是上面那個原因。那一條刪掉了。

| 元素的數量 | 升級前，一個畫面 | 升級後 |
| --- | --- | --- |
| 100 | 222 ms | 16.6 ms（畫面更新率的上限） |
| 500 | 1,118 ms | 16.6 ms |
| 1,500 | 3,349 ms | 16.6 ms |

**mutation test**：35 條。第一次抓到 16 條；沒抓到的 19 條多半是原本只有 reftest 守著的（不平滑的邊緣、模糊的東西的 blend mode、濾鏡跟著矩陣轉、陰影的半徑和 sigma……），補了 7 個 `raster` 的測試和 1 個字型的案例之後，18 條抓到。最後一條是上面那條髮絲線，拿掉了那段程式。

**測試**：

- `cargo test --workspace`：10,802 個過，1 個失敗、14 個跳過。失敗的是 `browser` 的 `a_page_hears_once_the_whole_body_has_come`，和這次的改動無關：它要求 body 比 header 晚 30 ms 以上收完，機器忙的時候 header 聽到得晚，差距就不夠。負載下舊的寫法 300 次失敗 6 次，改成從送出請求算起之後 300 次都過。rebase 到 RFC 0281 之後、用 push 上去的 fork 再跑一次：10,919 個過，0 個失敗（不含文件測試）。
- `test.py reftest`：全部和預期一樣。
- WPT（`css/filter-effects`、`css-backgrounds`、`css-masking`、`compositing`、`css-images`、`css-fonts`、`css-text-decor`、`css-text`、`css-writing-modes`、`css-pseudo`、`css-transforms`、`css-ui`、`css-color`、`html/canvas`、`svg`）：21 個和預期不同（16 個變成過、5 個失敗），升級前的 build 上是同樣的 21 個，所以不是這次造成的；預期檔沒有動。
- `sanity.py` 的八項、`cargo fmt --check`、clippy 都過。

**沒有試的**：macOS 和 Windows。

### 第 1 段：原型

2026-12-30，Linux（同一台筆電）。原型在 `0282-prototype` 和 fork 的 `remote-prototype`，兩個都只在這台電腦上，不合併。數字和怎麼量的在 `details.md` 的「第 1 段的原型：真的網頁」，照「已決定的事項」第 4 條對，結論是照 B 繼續（第 5 條）：

| | 量到的（大的 tile，每頁的中位數） | 落在 |
| --- | --- | --- |
| GPU process 的 CPU 時間，和 A 比 | 捲動 0.54、改大小 0.48 | 改大小是**停下來討論**（1/3 到 1/2），捲動是**改走 A**（超過 1/2） |
| 兩個 process 合計，和現在比 | 捲動 0.34、改大小 0.32 | 繼續（少一半以上） |
| 改到的上游原有的程式 | 多 140 行、少 66 行 | 繼續（300 行以內） |
| 任何一頁都不能比現在慢 | 最差的是 0.51（Wikipedia 捲動） | 過 |

這是同一天重量過的。第一次量時大的 tile 算成整個畫面一塊，「和 A 比」因此量成 0.39 和 0.38，決定第 5 條時看的是那兩個數字（`details.md`）。

- **MotionMark 那時的數字**：前七項合起來 1,063，後來發現不能拿來比，原因在 `details.md` 的「MotionMark」。第八項（Suits）跑不了，machopo 沒有它要的 SVG 介面。
- **彩色 emoji 畫錯的原因**：找到了，`details.md` 的「`vello_gpu` 畫得了什麼」。
- **檢查**：上游的 GPU 畫面測試經過兩半跑，740 個過、0 個失敗（lavapipe，沒有在 Radeon 上跑）；11 頁的每一塊 tile 和 CPU 的像素比過。原型沒有寫自己的測試，也沒有跑 mutation test、`sanity.py` 和 clippy。

### 第 2 段：形狀和文字

**2a，fork 的兩半**（2026-12-30，Linux，同一台筆電；同一天第 2 段做完之後 push 到 fork 的 `machopo`，舊的頂端是 tag `machopo-2026-12-30`）。比原型多的：

- 兩半用同一份上限（`BatchLimits`：命令和位元組）。原型沒有上限；只有執行的一半有也不夠：一個太複雜的 tile 會讓整批被拒絕，重畫再被拒絕一次，沒完沒了。所以記錄的一半自己先擋，把那個場景整個收回來（`RenderError::BatchTooLarge`）。
- 沒有畫到的 tile、檢查的程式裡會 panic 的寫法（clippy 的 lint）、換掉的中間 texture 都管到了。
- 快取滿了騰位子時，不丟上一次 render 剛用過的字：可能有場景還沒畫。
- 彩色 emoji 貼在整數的位置。上游的 8 張參考圖跟著換：差別只在邊緣的一排像素，以前因為位置是小數而被畫淡。

檢查：

- `glifo` 40、`vello_common` 195、`vello_cpu` 104、`vello_gpu` 157 個測試都過；`vello_tests` 用 CPU 的 6,417 個過，用 GPU 的 747 個經過兩半在 lavapipe 上過，都是 0 個失敗。`wgpu_remote` 的 6 個（不含弄壞資料的）在 Radeon 上也過。
- **弄壞的資料**：最終版 20,000 批（8 個 seed，lavapipe），沒有 panic，也沒有 wgpu 的驗證錯誤。弄壞的不在真的顯示卡上跑。
- **mutation test**：58 條，抓到 56 條，剩下兩條弄壞了也沒有差別。第一輪漏掉的是圖層的寬度上限、texture 變大之後丟掉舊的綁定、收回場景、可變字型的字也要算進最舊的四分之一，都補了測試。
- 改到的上游原有的程式：多 322 行、少 84 行，其中 180 行是快取滿了騰位子和它的測試。

**2b，`raster`**（2026-12-30，同一台筆電）。`Player` 改成對一個 trait（`Context`）泛型，`TileRecorder` 把 tile 記錄成一批資料。還沒有接上，machopo 的 tile 仍然都由 CPU 畫。從這一步到第 2 段做完的 commit，都要在 `ci.py fork vello` 打開、fork 停在 `cf63c046` 時才編得過：machopo 釘住它是在那之後。

- **兩種畫法用同一份程式**，包括 CPU 的：好幾個形狀合起來的裁切以前用遮罩，現在兩邊都多疊一層。點陣的字和裁切因此不再是「只有 CPU 畫得了」，剩下圖片、圖案、直接用在形狀上的六種 blend mode。
- **一批在上限的四分之一就收尾**，留地方給下一個 tile 的新字。自己一批還放不下的 tile 由 CPU 畫。
- **壞掉的記錄器**：畫到一半 panic，或新的字沒有畫進快取，那一批就不能執行，兩半一起換新的。
- 有圖片的 tile 在解碼之前就交給 CPU。

拿真的字比的時候，在 fork 找到、修好的（都併進 2a 的 commit 或自成一個）：

- **彩色 emoji 從快取貼時最多歪半個像素**：存進快取的是從外框的角開始畫的，而那個角不在整數上。外框改成整數，26 張參考圖跟著換（不用快取的差別很小）。
- **差一點點到整數的位置**：垂直方向高一個像素，水平方向往左最多四分之一個。原型在 `raster` 給每個字加 1/64，反而讓沒進快取的字差 4 階；改成在 fork 裡，離整數不到 1/64 的當成那個整數。
- **騰位子時清掉的格子沒有算進一批的上限**：一次最多約 2,600 格，超過時整批會被拒絕。改成先記著，下一個場景之前清，最多用掉一半。

檢查：

- `raster` 143 個測試，在 Radeon 和 lavapipe 上都過；`compositor` 279 個過。每一種 `PaintOp` 和 CPU 最多差 2，經過濾鏡的 4。
- fork 在 lavapipe 上：`glifo` 41、`vello_common` 197、`vello_cpu` 113、`vello_gpu` 157、`vello_tests` 7,179 個都過。在 Radeon 上經過兩半的，745 個過，4 個濾鏡的不過（2 到 10 個像素，最多差 6）；沒改過的上游在這張顯示卡上是同樣的 4 個、同樣的像素。
- **mutation test**：`raster` 41 條，第一次抓到 34 條；漏掉的是 canvas 中途寫像素的四種情況、裁切跟著座標走、圖片先被解碼、字沒畫進快取，補了 5 個測試後都抓到。fork 新的 19 條，第一次抓到 17 條，補了測試後都抓到。
- WPT（`css/css-masking`、`css/filter-effects`、`svg`、`html/canvas/element`）：4 個和預期不同（1 個變成過、3 個失敗），改動前就一樣。`test.py reftest` 170 個都和預期一樣。
- `sanity.py` 的八項、`cargo fmt --check`、clippy 都過。
- **CPU 的畫法沒有變慢**：`bench.py raster` 改大小時一個 tile 的時間，改動前後交錯跑。Gutenberg 103 到 104 → 105 到 108 µs、NewsSite-Next 88 到 89 → 88 µs（各兩次）；文字最多的 SQLite 跑了 8 對，後者是前者的 0.975 倍（每對 0.95 到 1.02）。

**沒有試的**：macOS 和 Windows。

**2c，`protocol` 和 `viz`**（2026-12-30，同一台筆電）。GPU process 收得下一批 tile、檢查、畫成 shared image，shader 在自己的 thread（`GpuRasterCompile`）上編。預設關著（`GpuPreferences.gpu_raster`），renderer 也還不會送。和原本寫的設計不同的地方直接改在 `README.md` 的「一批資料怎麼過去」和「GPU process 怎麼檢查」。

測試找到、修好的：

- **剛好用完圖層 texture 的網頁會被當成壞訊息**：執行的一半總是多算一張暫存用的 texture，記錄的一半只有用到才算。改成兩邊用同一個算法（fork）。
- **一批的最後一塊 region 不會剛好寫滿**，所以訊息要另外說命令有幾個字；原本把整塊都當成命令。

檢查：

- `viz` 整套 487 個測試，在 Radeon 和 lavapipe 上都過；這一步新的在機器很忙的時候又跑了 24 次，都過。`raster` 144 個也在兩張卡上過。`protocol` 151 和 28 個、`compositor` 279 個、`renderer` 512 個、`browser` 408 和 543 個都過。
- **mutation test**：`viz` 63 條、`protocol` 5 條、`raster` 2 條、fork 6 條。第一次漏 8 條：兩條只有在 lavapipe 上分得出來；一條是多餘的程式，拿掉了；一條改的寫法本來就看不出差別，換一種弄壞的方式；另外四條（字的快取的頁數、裝置換掉時沒在畫的 process、命令不在 region 裡、超過 shared image 上限的 tile）補了測試。之後都抓到，只剩 fork 的一條：它防的是 32 位元電腦上的溢位。
- `test.py browser fuzz` 的五個目標同時各跑 5 分鐘，沒有找到問題（`renderer_to_gpu` 24 萬次）。
- fork 在 lavapipe 上：`vello_gpu` 157、`vello_tests` 7,180 個都過；經過兩半的 751 個過、0 個失敗；弄壞的資料 20,000 批（8 個 seed）沒有 panic，也沒有 wgpu 的驗證錯誤。
- `sanity.py` 的八項、`protocol_overview.py --check`、`cargo fmt --check`、clippy 都過。

**2d，`compositor` 和 `shell`**（2026-12-30，同一台筆電）。`machopo --gpu-raster=gpu` 時，網頁的形狀和文字由 GPU process 上色；預設還是 `off`，自動測試也是。有圖片和圖案的 tile 要到第 3 段，現在照樣由 CPU 畫。

- 在真的 GPU process 裡（有 sandbox、dev 的 build）：shader 52 到 86 ms 編好，之後 5 到 12 ms 整頁就換成 GPU 畫的，16 個 tile 都是。GPU process 當掉、換一個新的之後，先用 CPU 畫，新的編好又換過去。
- 字、圓角、半透明、漸層、陰影混在一起的一頁，GPU 和 CPU 畫的最多差 4 階（`shell` 的 `gpu_raster`）。
- 原本打算檢查「可以」是不是已經換掉的那條通道說的，後來拿掉：`ipc` 關掉通道之後就不再交出它的訊息，走不到。

檢查：

- `compositor` 293 個測試（新的 14 個；其中經過真的 thread 和通道的，40 個 process 同時跑 200 輪都過）、`protocol` 151 和 28、`renderer` 512、`browser` 408 和 543、`shell` 152、23 和 1,245 個都過。
- `shell` 的整合測試跑了 5 次，有兩個和這份無關的測試各失敗過 1 次，都是測試自己在機器很忙時站不住的假設，`main` 上也一樣，沒有在這裡改：
  - `devtools::what_a_task_leaves_for_the_browser_goes_as_it_ends` 假設走網路的 `/doc` 比不用網路的 blob 先到；把 `/doc` 延遲 100 ms 就每次都失敗。
  - `script::a_timer_set_in_a_microtask_is_not_nested` 假設兩個 `setTimeout` 之間不會停 3 ms 以上。
- **mutation test**：`compositor` 46 條、`shell` 和 `renderer` 5 條。第一次漏 4 條，都是少測了一種情況（還沒看到的 tile、只有一種顏色的網頁、視窗模式的第一個畫面、背景解碼），補了 3 個測試之後都抓到。
- `test.py browser fuzz` 的五個目標同時各跑 5 分鐘，沒有找到問題（`gpu_to_renderer` 15 萬次、`renderer_to_gpu` 28 萬次）。
- `sanity.py` 的八項、`protocol_overview.py --check`、`cargo fmt --check`、clippy 都過。

**2e，重量和驗收**（2026-12-30，同一台筆電）。數字在 `details.md` 的「第 2 段：真的兩個 process」和「啟動」。

- 交給 GPU process 畫的 tile，兩個 process 的 CPU 時間合計是現在的一半，和原型一樣。整頁是 0.67：有圖片的 tile 還是 CPU 畫（第 3 段）。
- 第一個畫面沒有變慢：真的視窗各開 40 次，中位數 180 和 182 ms。
- pass 多的網頁省得少（CNN、Stripe、YouTube），時間在 `wgpu` 把每個 pass 寫給驅動，第 4 段的大 tile 要處理。
- `bench.py raster` 加上 `--gpu-raster`，和兩個 process 合計的一張表。第一版的 CPU 時間算錯：thread 結束之後，它的時間就從加總裡不見，Apple 出現負的數字；改讀 process 的時鐘。

整個第 2 段的檢查：

- `cargo test --workspace` 11,729 個都過；clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 都過；`raster_test.py` 19 個都過。
- 三個 crate 的 `gpu_raster` 在 lavapipe（`MACHOPO_GPU_ADAPTER=cpu`）上也都過。
- `test.py reftest` 170 個都過。暫時把 GPU raster 打開再跑一次，168 個過；另外 2 個只差在最後一位的四捨五入：`t1-border-styles` 12 個像素差 1，`r4-rounded-sides` 多 254 個差 1 的像素，剛好超過它允許的個數。
- 錄下來的 8 個網站各用兩種畫法截圖比：除了會動的內容（CNN 的廣告、Stripe 跳動的數字、Wikipedia 縮放的圓點），最多差 8 階，差超過 2 階的不到 0.02%。
- `test.py scenarios --window`：130 個裡過 128 個。另外 2 個是測試本身在 `main` 上就有的問題，和這份無關，沒有在這裡改：`demo-script` 的按鈕清單少了後來加的 5 個；`backgrounds` 按的那顆按鈕在這台的視窗裡只露出一點，按下去頁面會捲走，要比的圓餅圖就不在畫面上（截圖看過，圖有照樣變）。
- `test.py boundary` 整套：84 個情境裡 83 個和預期的一樣。`filtered-elements`（1,500 個有 `blur()` 和 `opacity` 的小元素畫五個畫面）原本預期 10 秒內畫不完，現在 2 秒就過，再跑 3 次也都過：第 0 段升級 Vello 之後，一個小元素的模糊從 4.1 ms 變成 0.43 ms。預期改成要過。`--explore 20` 的 20 個新 seed 都過。

### 第 3 段：圖片

**3a，`raster`**（2026-12-30，同一台筆電）。`TileRecorder` 把圖片畫成 GPU 上的 texture，記著哪些送過了、這一批要先送哪些、放掉哪些（`gpu_images.rs`）。不用改 fork：兩半本來就畫得了外面給的 texture。`compositor` 給的圖片上限先是 0，所以有圖片的 tile 還是由 CPU 畫，行為不變。

- 沒有空隙的背景圖案（一張圖片重複貼）也一起能用 GPU 畫了，本來排在第 4 段：它就是同一張 texture，取樣時重複。
- 已經在 GPU 上的圖片畫的時候不解碼；要看它是不是準備好了，也先問 GPU 上有沒有。
- 一張圖片用哪一層（縮小幾次）以前算兩次，畫的時候一次、看準備好了沒一次。現在只有一個算法，不會說好了卻用另一層。
- 新圖片累積到上限的十六分之一（16 MiB）就收尾這一批：送出去之前它們的像素要留在 renderer。
- 「差圖片」的計數從 log 和 `bench.py raster` 拿掉，圖片不再是 CPU 才畫得了的。

檢查：

- `raster` 158 個測試，在 Radeon 和 lavapipe 上都過；`compositor` 293 個、`viz` 的 `gpu_raster` 12 個過。整張、一部分、放大、縮小、轉斜、半透明、重複的圖片，四種取樣方式，GPU 和 CPU 最多差 3；不平滑的取樣，剛好落在兩個像素正中間的點會各選一邊。
- **mutation test**：54 條，第一次漏 8 條。拿掉一行多餘的程式，補了四個地方的測試（部分圖片的垂直位置以前就沒有測到），剩下 3 條弄壞了也沒有差別（`docs/test-gaps.md`）。
- `sanity.py` 的八項、`cargo fmt --check`、clippy 都過。

**3b，`protocol`、`viz` 和 `browser`**（2026-12-30，同一台筆電）。GPU process 收得下圖片了：送來的列拼成一張 texture，全部到齊才畫得了。`compositor` 還沒有送，行為不變。

- 訊息的順序是「重新開始」、「這幾張不用了」、圖片、tile。原本 tile 那一批裡「這是第一批」的記號拿掉，換成「重新開始」這一則：圖片在 tile 之前就要送，記號不能只在 tile 上。
- 帳在 `VizCompositorThread` 上算，texture 在 `CrGpuMain` 上。新的 GPU process 可能收到寫給舊的那一個的訊息，沒聽到「重新開始」的都不理會。
- 圖片的像素跟著下一批 tile 一起交給驅動，出錯時算得出是誰的；等著的超過 8 MiB 就先交，renderer 堆不高。
- 上限由 Browser 照機器的記憶體決定（256 或 128 MiB），和「可以」一起告訴 renderer，所以兩邊一定一樣。
- `compositor` 多做一件：記錄到一半結束時（換回 CPU、context lost）馬上請 GPU process 放掉，不等下一次「重新開始」。

檢查：

- `protocol`、`viz` 整個 crate 的測試和 `compositor` 293 個過；`viz` 畫 tile 的測試在 Radeon 和 lavapipe 上都過。
- `test.py browser fuzz`：五個各 4 分鐘，沒有找到問題。
- **mutation test**：65 條，漏 3 條。「重新開始」沒有還掉上一輪的帳：補了測試。沒有東西時不做 staging buffer：改成一塊空的 region 就是壞訊息，那個判斷拿掉。「重新開始」沒送成、那一批照樣送：3c 補測試。
- `sanity.py` 的八項、`cargo fmt --check`、clippy 都過。

**3c，`compositor`**（2026-12-30，同一台筆電）。`--gpu-raster=gpu` 時，有圖片的 tile 也由 GPU process 上色了。

- 新的圖片裝進 region（小的一起、大的分開）送出去，一塊送走才等下一塊，然後才送用到它們的 tile。
- 三個「先解碼」的地方都先問 GPU 上有沒有：等圖片的 commit、離屏的 tile、動圖的下一格。一個 process 的幾個網頁共用，另一頁送過的也算。
- 快速捲動時，還沒解碼的圖片照樣先跳過，GPU 畫的 tile 也是，解碼好了再畫一次。
- `bench.py raster` 把 GPU process 收圖片的時間（`GpuRaster::Images`）算進畫 tile 的時間裡。

檢查：

- `compositor` 299 個、`raster` 158 個測試過；`raster` 的 `gpu` 在 lavapipe 上也過。
- 錄下來的 8 個網站各用兩種畫法截圖比：YouTube 最多差 5 階，其他除了會動的內容最多差 2 階。Apple、GitHub、MDN、Stripe、YouTube 換過去之後幾乎全部的 tile 都由 GPU 畫；Wikipedia 和 Hacker News 剩下的是重複貼的 SVG 背景（第 4 段）。
- **mutation test**：`compositor` 25 條、`raster` 4 條。第一次漏 2 條（圖片切成一列一列送、快速捲動時跳過的圖片沒有傳下去），補了測試之後都抓到；一條弄壞之後會卡住，也算抓到。3b 留下的「重新開始」沒送成的那條，這裡的測試也抓到。
- `raster_test.py`、`sanity.py` 的八項、`cargo fmt --check`、clippy 都過。

**3d，重量和驗收**（2026-12-30，同一台筆電）。數字在 `details.md` 的「第 3 段：圖片也搬過去」。

- 畫 tile 的時間，11 頁的中位數從現在的 0.67 倍（第 2 段）降到 0.59。圖片多的省得最多：YouTube 0.92 到 0.59，Stripe 0.90 到 0.59。
- 還沒省到的：重複貼的 SVG 背景還是 CPU 畫，和一個 tile 好幾個 pass（都是第 4 段）；當場解碼圖片，兩種畫法都一樣。
- Apple 捲動時最長的一次更新看起來變長（四次平均 12 到 24 ms），查了不是 GPU 的關係：第一次捲動時圖片還沒先解碼好，就當場解碼，看先後順序，用 CPU 畫的四次裡也有一次。

整個第 3 段的檢查：

- `cargo test --workspace` 11,759 個都過；clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check`、`raster_test.py` 都過。
- `raster`、`viz` 的 GPU 測試在 lavapipe 上也都過。
- `test.py reftest` 170 個都過。暫時把 GPU raster 打開再跑一次，167 個過：第 2 段的那 2 個，加上 `hr-legacy` 的一個像素差 1（180 和 181），都是最後一位的四捨五入。
- `test.py scenarios --window`：130 個裡過 128 個，沒過的是第 2 段就查過、和這份無關的那 2 個。
- `test.py boundary` 整套 84 個情境都和預期的一樣，`--explore 20` 的 20 個新 seed 都過。
- `test.py browser fuzz` 在 3b 跑過，之後沒有再動 `protocol` 和 Browser 這一側。

### 第 4 段：大的 tile，和剩下的畫法

**4a，2048×512 的 tile**（2026-12-30，同一台筆電）。GPU process 說「可以」之後整頁重切成大的 tile，說「不行」就切回 256×256。不用改 fork。

- 換人畫時，準備 tile 的那一步把每個 layer 重切。正在閒的時候先畫離屏 tile 時換掉的話，看得到的部分在下一個 frame 之前補好。
- **只有 CPU 會畫的 tile 也是大的**：CPU 畫好整塊，當成一張只有它用的圖片送過去，GPU process 原樣貼上去。沒有加新的訊息。不這樣做的話，一頁裡會有兩種大小的 tile。連圖片都送不出去時（一塊比圖片的上限還大），整頁換回 CPU，同一個 frame 就重切、重畫。
- 疊圖層用的 texture 上限從 2048×2048 改成 4096×2048：模糊的圖層比它的 tile 大。用到多大才長到多大。錄下來的 9 頁裡，4096×2048、4096×1024、2048×1024 都沒有一塊因為這個上限留給 CPU；高度留 2048，是為了 tile 變高之後，模糊能從 tile 外面拿到的距離和以前差不多（768 px，以前 896）。
- 閒的時候一次先畫 2 塊：中位數 0.8 到 1.4 ms、最長 1.7 ms，和 CPU 一批的 1 到 2 ms 一樣。1 塊是 0.2 到 1.1 ms，4 塊最長到 2.5 ms。
- 這時留給 CPU 的都是圖案（4c 做完就沒有了）。換過去之後的 tile 裡：Hacker News 85%（318 塊裡 273 塊）、CNN 31%（278）、Wikipedia 28%（212），Stripe 6 塊、MDN 3 塊，其他三個沒有。**幾乎全部是只出現一次的 SVG 背景**（小圖示，畫的時候也先畫成一張圖），真的重複的只有 Stripe 的一個 20×20 的圖案，一塊 tile 裡重複兩千多次。這裡原本寫「其他沒有」，是錯的。
- tile 的記憶體沒有超過上限的時候。

順便修掉一個以前就有的錯（單獨一個 commit）：字剛好在兩個可以畫的位置中間時，跨過 tile 左邊或上邊的那個字，左右兩半會差 1/4 像素，上下會差一整個像素。CPU 畫的也一樣。是這次截圖比對時，MDN 有兩個字不一樣才發現的；只重畫一小塊時（4b）會更常碰到。

檢查：

- `compositor` 304 個、`raster` 161 個、`protocol` 188 個、`viz` 497 個測試過；`raster` 和 `viz` 的 GPU 測試在 lavapipe 上也過；`shell` 的 `gpu_raster` 過。和字、變形有關的 reftest 8 個過。
- **mutation test**：46 條。第一次漏 9 條、有一條沒編成功，補了測試、拿掉一個多餘的判斷之後，剩下一條弄壞了也沒有差別（`docs/test-gaps.md`）。
- `test.py browser fuzz`：五個各 4 分鐘，沒有找到問題。
- 錄下來的 8 個網站各用兩種畫法截圖比：YouTube 最多差 5 階，其他除了會動的內容最多差 2 階，和 256×256 時一樣。
- `sanity.py` 的八項、`protocol_overview.py --check`、`cargo fmt --check`、clippy 都過。

**4b，只重畫有變的部分**（2026-12-30，同一台筆電）。GPU process 畫過的 tile 變了，只記錄、只畫有變的那一塊，其他的從舊的那張複製。不用改 fork：那一塊當成一個小的 tile 畫。

- **一塊的大小對齊到 64 的倍數**，texture 才不會每次大小都不同。變的超過一半就整塊重畫：剩下的也要複製，不划算。
- **舊的那張不直接改**：前一個 frame 可能還在畫面上。做一張新的，先複製舊的，再蓋上變的那一塊。
- **放不下新舊兩張時整塊重畫，舊的先放掉**。Viz 給一個 renderer 的上限是 tile 記憶體的兩倍，超過會結束它，所以 tile 的記憶體照舊守著原本的上限。
- 還沒重畫又再變的，範圍累積起來一次畫。
- **一小塊在動時不再比 CPU 慢**：每格（兩個 process 合計）1080p 0.34、2560×1600 0.38、4K 0.32 ms，CPU 是 0.92、0.56、0.72，整塊重畫是 1.36、0.68、0.53（`details.md` 的「tile 的大小」）。
- 捲動和改大小沒有變慢：Wikipedia、GitHub、MDN、Apple 各兩輪，和 4a 的差別都在兩輪之間的誤差裡。

以前 paint 少報了「哪裡變了」，同一個 tile 裡有別的東西變時會順便蓋掉，現在會留在畫面上。所以另外做了一次檢查（程式沒有留下來）：每次 commit 用 CPU 把舊的和新的內容各畫一次，比對沒說有變的地方。一個隨機改幾十種東西的網頁（邊框、陰影、濾鏡、變形、文字、表單、SVG、捲動……）跑了 16 個種子、scale 1、1.5、2，加上錄下來的 7 個網站（CNN 在 debug build 裡太慢，沒載完），共約 16 萬塊 tile，一處都沒少報；故意把範圍縮小 4 px，同一頁的 4 個種子就抓到兩千多處。

檢查：

- `compositor` 315 個、`protocol` 189 個、`viz` 501 個測試過；`raster` 和 `viz` 的 GPU 測試在 lavapipe 上也過；`shell` 的 `gpu_raster` 多了連續三次小改動，每次都只重畫一塊，畫面和 CPU 畫的最多差 4 階。`paint`、`inline` 的 reftest 16 個過。
- **mutation test**：58 條。第一次漏 12 條、有一條沒編成功，補了測試、拿掉一個多餘的判斷之後，剩下一條弄壞了也沒有差別（`docs/test-gaps.md`）。
- 同一個隨機的網頁改 80 次之後截圖，12 個種子：只畫變的部分和整塊重畫，最多差 3 階，除了淡出中的捲軸（兩張截圖的時間差）。差 3 的有兩個：一個是整塊裡有重複的圖案、由 CPU 畫，而只畫的那一塊裡沒有、由 GPU 畫；另一個只有 2 個像素，沒有再追。
- 錄下來的 8 個網站各用兩種畫法截圖比：和 4a 時一樣。
- `test.py browser fuzz`：五個各 4 分鐘，沒有找到問題。
- `sanity.py` 的八項、`protocol_overview.py --check`、`cargo fmt --check`、clippy 都過。

**4c，剩下的畫法**（2026-12-30，同一台筆電）。分成兩個 commit，都不用改 fork。

- **只出現一次的 SVG 背景直接畫它的形狀**，不先畫成一張圖。兩種畫法都改了，CPU 的那條路也少畫一次。
- **重複的圖案，一小塊由 GPU 畫一次，留著重複貼**（「已決定的事項」第 10 條）。一批的訊息多了「自己要畫哪幾張」，和送來的圖片同一本帳；之後的 tile 是同一塊就直接用。
- 每個漸層背景在每次 paint 都是新的物件，所以漸層照內容比；SVG 照是不是同一份 display list；圖片照編號。
- 裡面有還沒解碼的圖片的那一塊，只給那個 tile 用，不留著：不然缺圖的那張會一直被貼。
- **順便補上一個洞**：renderer 送的圖片不合規定時，Viz 告訴了 Browser，但沒有叫 GPU 那一側停手，所以那個 renderer 被結束之前還可以繼續畫。以前沒有害處（沒算進帳的圖片不會做出來），現在一批會自己做 texture，就要先停。
- 點陣的字（彩色 emoji）確認過由 GPU 畫：`a_gpu_draws_text_from_its_cache_as_a_cpu_draws_it` 有一種這樣的字型。

**換過去之後，8 個錄下來的網站沒有一塊 tile 留給 CPU**（載入、捲動、改大小，共 4,426 塊）。4c 之前是 Hacker News 85%、CNN 31%、Wikipedia 28%。還會由 CPU 畫的只剩：shader 編好之前的畫面，和自己就超過一批上限的 tile，那 8 個網站都沒碰到。

檢查：

- `raster` 177 個、`protocol` 190 個、`compositor` 316 個、`viz` 504 個測試過；`raster` 和 `viz` 的 GPU 測試在 lavapipe 上也過。`shell` 的 `gpu_raster` 的網頁多了重複的 SVG 和漸層，也確認那一頁沒有 tile 留給 CPU。
- reftest `backgrounds svg images paint effects` 65 個過。WPT 的 `css/css-backgrounds`、`svg/embedded`、`css/css-images` 9,852 個檢查，只有 8 個和預期不同：`object-fit`、`object-position` 的 PNG 那幾個本來預期會失敗，現在過了；改之前的程式也一樣。
- **mutation test**：第一部分 18 條漏 1 條，第二部分 78 條漏 9 條。補了測試、拿掉一個多餘的清除之後，剩下三條弄壞了也沒有差別（`docs/test-gaps.md`）。
- 錄下來的 8 個網站各用兩種畫法截圖比：和 4b 時一樣。MDN 左邊的目錄有時會差一點位置，是網頁自己捲過去的先後，用 CPU 畫的五次裡也有一次；和那一次的比，最多差 2 階。
- `test.py browser fuzz`：五個各 4 分鐘，沒有找到問題。
- `raster_test.py`、`sanity.py` 的八項、`protocol_overview.py --check`、`cargo fmt --check`、clippy 都過。

**4d，重量和驗收**（2026-12-30，同一台筆電）。數字在 `details.md` 的「第 4 段：大的 tile，只重畫有變的，圖案也搬過去」和「tile 的大小」。

- 畫 tile 的時間，11 頁的中位數從 0.59 倍（第 3 段）降到 **0.39**；兩個 process 全部的 CPU 時間，捲動 0.90、改大小 0.69。
- 最長的一次更新，中位數從約 12 ms 降到 2 到 3 ms。
- tile 的大小在空著的機器上重量，三種螢幕、四種大小：2048×512 照舊。
- 還沒省到的：當場解碼圖片，兩種畫法都一樣，CNN 一次最久約 90 ms。

整個第 4 段的檢查：

- `cargo test --workspace` 11,805 個過。第一次有一個失敗：`browser` 的 `made_messages_have_tiles_drawn` 用亂數湊訊息，4c 的訊息多了圖片的欄位，1,000 次湊不出「合格、但 sink 不是它的」那一種；改成 10,000 次。4c 時只跑了 fuzz，沒跑到這個測試。
- `test.py reftest` 170 個都過。暫時把 GPU raster 打開再跑一次，166 個過：第 3 段的那 3 個，加上 `f1-iframe-box` 的 14 個像素差 1，都是最後一位的四捨五入。這 4 個不是每次都差：之後重複跑 8 次，每次是其中的 2 到 4 個。原因見第 5 段的「Linux」。
- `test.py scenarios --window` 用預設的和打開 GPU raster 的各跑一次，都是 130 個裡過 128 個，沒過的是第 2 段就查過、和這份無關的那 2 個。
- `test.py boundary` 整套 84 個情境都和預期的一樣，`--explore 20` 的 20 個新 seed 都過。
- clippy、`cargo fmt --check`、`sanity.py` 的八項、`protocol_overview.py --check` 都過。

### 第 5 段：三個平台

2026-12-30 把 branch 接到 `main` 的 `53f5667ba`，讓 macOS 和 Windows 可以開始。接上之後在 Linux 上重跑了整套：`cargo test --workspace` 12,152 個過；reftest 170 個、headless 的情境 184 個都過；打開 GPU raster 的視窗情境 135 個裡過 134 個（沒過的是原本就有問題的 `backgrounds`）；`raster`、`viz`、`shell` 的 GPU 測試在 lavapipe 上都過；`test.py boundary` 84 個和 `--explore 20` 都和預期一樣；`browser fuzz` 五個各 2 分鐘沒有找到東西；clippy 和靜態檢查都過。`bench.py raster` 的第四張表原本只有 Linux 印得出來，改成每個平台都有，讀不到的 CPU 時間留空。

在另外兩台上做下面這些，結果寫在這一節，各平台一段。

**怎麼打開**：`machopo --gpu-raster=gpu`。log 有一行 `viz: the shaders that draw tiles are compiled` 就是可以用了；`viz: no tiles are drawn on the GPU` 是沒有能用的 GPU。測試的工具沒有這個開關，要跑「打開的」時，暫時改下面兩處，跑完改回來，不要 commit。改了之後先確認真的有用 GPU 畫（log 有第一行），不然測的還是 CPU 畫的：
   - `crates/shell/src/main.rs` 的預設值 `gpu_raster: GpuRasterDrivers::Off` 改成 `GpuRasterDrivers::Gpu`：reftest、WPT 和 `test.py scenarios --window` 用的。
   - `crates/shell/tests/scenarios.rs` 的 `set_gpu_preferences` 加上 `gpu_raster: GpuRasterDrivers::Gpu`：不帶 `--window` 的 `test.py scenarios` 用的，它不看上面那個預設值。

1. **畫得對不對**
   - 在真的顯示卡上：`cargo test -p raster gpu`、`cargo test -p viz -- gpu_raster tiles::`、`cargo test -p shell --test it gpu_raster`。`raster` 的那一個把每一種畫法都和 CPU 的比。
   - `test.py reftest` 和 `test.py scenarios --window`，預設的和打開的各一次。Linux 上打開時，reftest 有 2 到 4 個只差四捨五入，每次不一樣（原因在下面「Linux」的第一條）；別的平台不一樣的話，把是哪幾個、差多少寫下來。
   - 打開之後用手看：捲動、拖著邊改視窗大小、縮放、換分頁、最小化再打開、睡眠再醒來；字清不清楚，有沒有閃或留著舊的內容。
2. **有沒有變快**，插著電、機器空著時量：
   - 先跑 `python3 scripts/bench/raster/raster_test.py`，工具自己要過。
   - 真實網站的錄檔不在 repo 裡：從 Linux 的那台複製 `../third_party/recorded_pages/`（8 個 zip，63 MB），或用 `bench.py raster --record` 自己錄一份。數字只和同一台、同一份錄檔的比。
   - `python3 scripts/bench.py raster --runs 2 --gpu-raster off --name 5-off-1`，再換成 `gpu`、`5-gpu-1`，然後兩種各再一輪。比第四張表的「Tiles, ms」：兩個 process 合計的。CPU 時間那幾欄只有 Linux 有。
   - **tile 的大小**：把 `protocol::gpu_raster::MAX_TILE_SIZE` 改成 1024×512 和 4096×512 各量一次（`details.md` 的「tile 的大小」有 Linux 的）。要差到比兩輪之間的差距大，才值得提。
3. **啟動**：真的視窗載入本機一頁文字，`off` 和 `gpu` 交錯各開 40 次，從啟動程式到第一個畫面畫完（`details.md` 的「啟動」）。
4. **GPU 的記憶體**：開錄下來的 Stripe 和 CNN，捲到底，`off` 和 `gpu` 各看一次 GPU process 用了多少（Linux 的在 `details.md` 的「GPU 的記憶體」）。Windows 要用換過配置器設定（`MemoryHints::MemoryUsage`）的版本量。
5. **耗電**（只有 MacBook）：用電池，同一頁一直慢慢捲 5 分鐘，兩種各一次，比平均的瓦數。先關掉自動亮度，剛拔電源的頭一兩分鐘不要算（Linux 的在 `details.md` 的「耗電」，這兩件事都讓數字錯過一次）。
6. **Windows 另外要看的**：編 shader 的 thread 沒有第一條 thread 的 token，而且 GPU process 進 sandbox 時它正在編。看 shader 有沒有每次都編好，第一個畫面有沒有卡住。Linux 上沒有問題（seccomp 一次套到所有的 thread），第 2 段在真的 GPU process 裡確認過。

找到的錯和修法也寫在這一節，一件事分開一個改動；要改 Vello 的 fork、或作法有得選的，先列選項問過再做。

**Linux**（2026-12-30，同一台筆電）

- **打開時 2 到 4 個 reftest 有時候過、有時候差最後一位，不是畫錯。** 把那 8 頁（測試和對照各 4 頁）分別用 CPU 和 GPU 畫、比每個像素：`t1-border-styles`、`hr-legacy`、`f1-iframe-box` 的測試和對照，兩張都由 GPU 畫時一模一樣，都由 CPU 畫時也是。只有一張由 CPU、一張由 GPU 畫時才不同：renderer 聽到「可以」之前的第一個畫面由 CPU 畫（「已決定的事項」第 7 條），截圖有時候就截到它。`r4-rounded-sides` 兩張都由 GPU 畫時也超過它容許的像素數（458，容許 260），只有它要放寬。所以要拿 reftest 用 GPU 的路跑的話，得先等 renderer 換過去再截圖。
- **GPU 的記憶體**：`wgpu` 預設一次跟驅動要 128 MiB 以上，大半沒用到，CPU 畫也一樣。改成省記憶體的設定，時間沒有變；捲到底時，GPU 畫的 Wikipedia 從 482 MiB 降到約 230 MiB。數字、還多出多少在 `details.md` 的「GPU 的記憶體」。`viz` 全部的測試在顯示卡和 lavapipe 上各跑五次都過；把設定改回去，新的測試會失敗。
- **圖片送上 GPU 之後，CPU 那一份丟掉**：圖多的四頁，renderer 少用 99 到 138 MiB，時間沒有變（`details.md` 的「圖片在 CPU 的那一份」）。`raster` 179 個、`compositor` 317 個測試都過，`raster` 和 `shell` 的 GPU 測試在 lavapipe 上也過。弄壞 10 處，9 處有測試失敗；另一處（送失敗時不丟）和原本的一樣，因為送失敗時整份記錄已經不在了。
- **耗電**：用電池，慢慢捲或停著時 GPU 畫沒有比較耗電，晶片少 1% 到 2%（`details.md` 的「耗電」）。
- **MotionMark**：GPU 畫的七項合起來是 CPU 畫的 1.43 倍，只有 Multiply 慢 6%（`details.md` 的「MotionMark」）。
- **情境在最後的程式上重跑**，改的是上面「怎麼打開」的兩處，也數了 GPU process 畫的次數：不用視窗的 184 個都過，視窗的 135 個裡過 134 個（沒過的照舊是 `backgrounds`）。

**macOS**（2026-12-30 到 31，MacBook Air：M4，10 核 CPU、10 核 GPU，24 GB，2560×1664 的 Retina；macOS 26.7.3，Metal）

GPU raster 沒有找到畫錯的地方，沒有改程式。大部分在 `af18735fe` 上做；之後 branch 多了省記憶體的兩個改動，接到 `f8db30cb2` 重量了 GPU 的記憶體，重跑了 GPU 的測試、reftest 和一部分的速度，啟動、耗電、視窗的情境和用手看沒有重做。

macOS 的「畫得對不對」：

- 真的顯示卡上的測試都過：`raster` 38 個、`viz` 30 個、`compositor` 33 個、`shell` 1 個。
- reftest 170 個，預設的和打開的都過。打開的在 `af18735fe` 上跑了 13 次、在 `f8db30cb2` 上 3 次，沒有一個不一樣，Linux 上那 2 到 4 個有時候差最後一位的這裡沒有。
- **reftest 打開時要加 `--processes 2`**：照預設一次開很多個瀏覽器，大家同時編 shader，網頁的 tile 只有兩成是 GPU 畫的（526 塊裡 102 塊），多半沒有測到。16 次裡 9 次是 2 個瀏覽器，數過的 8 次幾乎每一塊都是 GPU 畫的（381 到 395 塊，最多 4 塊不是）。
- 視窗的情境 135 個，預設的和打開的都過；`backgrounds` 在這台兩種都過。打開的那次，每一個的 log 都有 shader 編好的那一行。
- 兩次的 238 張截圖逐張比：154 張一樣或只差四捨五入（最多 3/255）。另外 84 張差得比較多，查了每一張差在哪個位置，挑 26 張放大來看，都是動畫、影片或計時停在不同的時刻，或網址裡的 port。
- 用手看（2026-12-31，真的視窗，GitHub、CNN、Wikipedia）：捲動、拖著邊改大小、放到最大和進出全螢幕、換分頁、最小化再打開、闔上螢幕睡約 30 秒再醒來，都正常，字清楚，沒有閃或留著舊的內容。整段的 3,725 塊 tile 都是 GPU 畫的，GPU process 沒有當掉。
- 縮放：machopo 還沒有網頁縮放，改用 1、1.25、1.5、3 倍的螢幕比例各開三頁，比兩種畫法的截圖。12 組都沒有畫錯：11 組最多差 8/255，另一組多差的是淡出到一半的捲軸。

macOS 的「有沒有變快」：

`raster_test.py` 過。錄檔是這台自己錄的，10 頁；Apple 錄不了，macOS 對 `apple.com` 的憑證有自己的規定（pinning），不接受錄製用的憑證。插著電，`off`、`gpu`、另外兩種大小輪流，各兩輪，每輪每頁 2 次。第四張表的「Tiles, ms」（兩個 process 合計），兩輪的平均：

| 網頁 | 捲動 `off` | 捲動 `gpu` | 改大小 `off` | 改大小 `gpu` | 合計的比例 |
| --- | --- | --- | --- | --- | --- |
| gutenberg | 176 | 43 | 294 | 100 | 0.31 |
| sqlite | 0 | 0 | 767 | 380 | 0.50 |
| newssite-next | 93 | 19 | 866 | 136 | 0.16 |
| Wikipedia | 290 | 74 | 707 | 187 | 0.26 |
| GitHub | 31 | 7 | 402 | 124 | 0.30 |
| MDN | 217 | 60 | 567 | 155 | 0.27 |
| Hacker News | 1 | 0 | 505 | 337 | 0.67 |
| CNN | 463 | 313 | 175 | 76 | 0.61 |
| Stripe | 746 | 317 | 756 | 332 | 0.43 |
| YouTube | 655 | 237 | 682 | 181 | 0.31 |

- 比例的中位數 0.31（捲動 0.27，改大小 0.33），每一頁都變快；Linux 是 0.39。每一輪和平均多半差 5% 以內。Stripe 改大小時例外：`gpu` 的兩輪是 163 和 502 ms，慢的那輪多了準備和上傳圖片的時間（`GpuRaster::Images` 0 和 108 ms），為什麼有時候要、有時候不用，沒有查。
- 一次更新最久的，改大小時中位數從 9.4 降到 2.7 ms。捲動時從 3.1 降到 0.7 ms，但圖片多的頁沒有變短：CNN 51 和 50 ms，Stripe 36 和 40 ms，YouTube 23 和 21 ms。
- **tile 的大小留在 2048×512**：1024×512 的合計是它的 1.16 倍；4096×512 是 1.07 倍，捲動時 0.98 倍，都在兩輪的差距裡。
- 上面是 `af18735fe` 的。省記憶體的兩個改動沒有讓它變慢：gutenberg、newssite-next、CNN、YouTube 新舊交錯各兩輪，合計是改之前的 0.98 到 1.02 倍。

macOS 的「啟動」：

真的視窗、有 sandbox，本機一頁文字，`off` 和 `gpu` 交錯各開 40 次，從啟動程式算起，ms：

| | `off` 的中位數 | `gpu` 的中位數 | `off` 最慢的四次 | `gpu` 最慢的四次 |
| --- | --- | --- | --- | --- |
| shader 編好 | | 173 | | 190、190、193、207 |
| 網頁的第一批 tile 好了 | 246 | 244 | 262、263、279、292 | 259、262、274、280 |
| 第一個畫面交給 GPU 畫 | 246 | 244 | 262、263、279、292 | 259、262、274、280 |
| 第一個畫面畫完 | 252 | 251 | 275、276、292、305 | 275、287、291、307 |

- 沒有變慢，40 次都從第一個畫面就是 GPU 畫的。
- 和 Linux 不一樣的是，Metal 把編好的 shader 存在使用者的快取資料夾，GPU process 的 sandbox 讓它讀寫，所以平常只要 6 到 7 ms；包成 `.app` 也一樣。
- 快取裡沒有的時候要約 0.6 秒，碰到兩次：631 和 611 ms。後面那次開的是真的視窗：第一個畫面先由 CPU 畫，260 ms 畫完，沒有等 shader。

macOS 的「GPU 的記憶體」：

錄下來的網頁捲到底，GPU process 的 footprint（活動監視器的「記憶體」），headless、scale 2、1280×800，各兩次的平均，MiB：

| | 載入完 | 捲動時最多 | 捲到底 |
| --- | --- | --- | --- |
| Stripe `off` | 364 | 676 | 598 |
| Stripe `gpu` | 499 | 900 | 748 |
| CNN `off` | 211 | 269 | 235 |
| CNN `gpu` | 334 | 551 | 435 |

- 捲到底時多 150 和 200 MiB。看得到的一部分是 tile 變大：CNN 的網頁最多用到的 tile 從 63 變 173 MiB。其餘應該多半是留在 GPU 上的圖片，沒有分開量。
- `wgpu` 省記憶體的設定在這裡看不出作用：改之前 `gpu` 捲到底是 750 和 425 MiB，和現在差不多。
- 圖片送上 GPU 之後丟掉 CPU 那一份有用：`gpu` 的 renderer，Stripe 從 532 降到 451 MiB，CNN 從 1,019 降到 938 MiB，比 `off` 的 512 和 1,014 MiB 少。

macOS 的「耗電」：

用電池，錄下來的 Wikipedia，1280×800 的真視窗，螢幕亮度固定，每秒捲 360 px，在頁首和頁尾之間來回。順序是 `gpu`、`off`、`off`、`gpu`，每次捲 190 秒。瓦數是整台機器的（電池控制器累加的 `AccumulatedSystemLoad`，每 60 秒才更新一次，所以每次只算得到中間的 120 秒）：

| | 第一次 | 第二次 | 平均 | machopo 用的 CPU（一個核心是 100%） |
| --- | --- | --- | --- | --- |
| `off` | 3.83 W | 3.92 W | 3.88 W | 52% |
| `gpu` | 4.09 W | 3.82 W | 3.96 W | 46% |

差 0.08 W，比同一種的兩次之間（`gpu` 差 0.27 W）還小，所以看不出誰比較省電。CPU 少用一點，但整台機器沒有因此省電。

找到一個錯，和 GPU raster 無關：慢慢往下捲這頁 Wikipedia 時，會一直被拉回 20 px，卡在 456 px 附近過不去。`off` 和 `gpu` 一模一樣（720 個畫面裡 149 個往回跳）。是 scroll anchoring：網頁的 script 沒有捲，可見的內容也沒有移動，它卻補了 -20 px；設 `overflow-anchor: none` 就不會。為什麼補錯還沒查。上面的耗電是關掉它之後量的，第一次沒關、頁面卡住，那次的數字不用。

**預設打開，和收尾**（5d；macOS 和 Windows 都過了才做，哪一台做都可以）

1. **先決定** CI 上要不要拿一部分 reftest 用 GPU 的路在 lavapipe 上再跑一次（`README.md` 的「待決定」）：列選項問過再做。要跑的話，截圖得等 renderer 換到 GPU 之後，`r4-rounded-sides` 容許的像素數要放寬（上面「Linux」的第一條）。另外兩台量出別的 tile 大小明顯比較好時，也在這時候問。
2. **把 branch 接到最新的 `main`**。接完要 force push，推之前先問。
3. **改預設值**：`crates/shell/src/main.rs` 的 `gpu_raster` 改成 `GpuRasterDrivers::Gpu`，連同那個檔案的 `--help`、測試 `a_gpu_draws_the_pages_tiles_if_told_to`。`crates/shell/src/lib.rs` 的留在 `Off`：那是測試裡的瀏覽器用的。
4. **自動測試照舊用 CPU 畫**（`README.md` 的「測試」），所以啟動 `machopo` 執行檔的地方要加 `--gpu-raster=off`：
   - `tests/wpt/wptrunner_machopo` 的 `__init__.py`（WPT、reftest、wdspec）、`scripts/boundary/run.py`、`scripts/window_pixels.py`、`scripts/webgl/conformance.py`。
   - `crates/shell/tests/it/` 裡會起執行檔、又比畫面或數 GPU process 的工作的那幾個，一個一個看。
   - `crates/shell/tests/scenarios.rs`：`--window` 時起執行檔，要加；不帶時自己設 `GpuPreferences`，已經是關著的。
   - `bench.py` 不加：量的就是使用者拿到的樣子。
5. **文件**：`docs/limitations.md` 說 `--gpu-raster` 還沒做完的那一條，只在 Linux 上跑過的那一點拿掉；`docs/architecture.md`、`crates/shell/README.md` 裡說預設是 `off` 的地方；`docs/testing.md` 寫自動測試為什麼關著。
6. **整份再驗收一次**：`cargo test --workspace`、fmt、clippy、八個 `sanity.py`、`protocol_overview.py --check`、`ci.py patches --check`、reftest、`test.py scenarios` 和 `--window`、`test.py boundary` 和 `--explore 20`、`browser fuzz`。視窗的情境裡 `backgrounds` 在有的視窗大小會失敗，`main` 也一樣（第 4 段的檢查），不是這份造成的。
7. **合併**：使用者 2026-12-30 決定整份做完才合併，合併前先問，只用 fast-forward。照 `docs/README.md` 的「一份 RFC 做完時」收尾。RFC 0284 的第 1 段在等這份進 `main`。

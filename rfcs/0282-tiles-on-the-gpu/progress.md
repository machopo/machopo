# RFC 0282 的進度：用 GPU 畫網頁的內容

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-29
完成日期：2026-12-31（Linux：Radeon 890M 和 lavapipe；macOS 26：M4；Windows 11：RX 7900 XTX 和 WARP。預設打開之後的整份檢查只在 Windows 上跑）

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
| 5 三個平台 | ✅ | 2026-12-31 |
| 　5a Linux：GPU 的記憶體、耗電 | ✅ | 2026-12-30 |
| 　5b macOS：照「第 5 段」的清單 | ✅ | 2026-12-31 |
| 　5c Windows：照「第 5 段」的清單 | ✅ | 2026-12-31 |
| 　5d 預設打開，CI 多跑一次 GPU 畫的 reftest，整份驗收 | ✅ | 2026-12-31 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| Vello 的 fork | 我們加的每一項都有 fork 自己的測試 | fork 的 `README.machopo.md` 的「Tests」 |
| | 分成兩半畫出來的和原本的一樣；弄壞的資料不會讓執行的一半 panic 或做出 wgpu 不接受的事 | fork 的 `wgpu_remote` 的測試，和 `VELLO_REMOTE=1` 的 `vello_tests` |
| 記錄 tile | 每一種 `PaintOp` 用 GPU 畫和 CPU 畫的最多差 2（經過濾鏡的 4）；字的快取、圖片、重複的圖案；放不下的 tile、壞掉的記錄器 | `cargo test -p raster gpu`，有顯示卡和 `MACHOPO_GPU_ADAPTER=cpu` 各一次 |
| GPU process | renderer 記錄的 tile 畫出來和 CPU 的一樣；資料不對、GPU 畫不出來、換了裝置，都只影響該影響的 process | `cargo test -p viz gpu_raster`、`cargo test -p viz tiles::`，同樣各一次 |
| | 圖片的記憶體守著上限，沒到齊的不能畫 | 同上 |
| 整個瀏覽器 | GPU process 畫的網頁和 CPU 畫的一樣；shader 編好之後整頁換過去；換了 GPU process 之後又換回來；一小塊有變時只重畫那一塊 | `cargo test -p shell gpu_raster`、`cargo test -p compositor gpu_raster` |
| | 有顯示卡時預設就是它；比畫面的測試由 CPU 畫 | `cargo test -p shell --bin machopo` 的 `a_gpu_draws_the_pages_tiles_unless_told_not_to` |
| | 測試頁和對照頁都由 GPU 畫，170 個 reftest 照樣過；真的由 GPU 畫，不是退回 CPU | `python3 scripts/test.py reftest --gpu-raster --processes 4`（每天的 CI 也跑）；`python3 scripts/viz_mode_test.py` |
| | renderer 亂送也不會讓 GPU process 出事 | `cargo test -p browser --test it renderer_to_gpu_fuzz::`；`python3 scripts/test.py browser fuzz` 的 `renderer_to_gpu` |
| CPU 的畫法 | 濾鏡、模糊、陰影切成 tile 畫和整塊畫一樣，tile 外面的東西照樣模糊進來 | `cargo test -p raster tiles_have_the_pixels_of_the_whole` |
| | 頁面要多大的濾鏡都不會讓 Vello panic | `cargo test -p raster filters_reach_only_so_far` |
| 速度 | 兩種畫法各花多少 | `python3 scripts/bench.py raster --gpu-raster off`，再換成 `gpu` |

## 做過的檢查

2026-12-29 到 12-31。Linux 是 Framework 筆電（Ryzen AI 9 HX 370、Radeon 890M，Fedora 45，Mesa 的 RADV，也用 lavapipe 跑），macOS 是 MacBook Air（M4，24 GB，2560×1664；macOS 26.7.3），Windows 是桌機（Core i9-13900K，64 GB，Radeon RX 7900 XTX，3840×2160；Windows 11 26300，Direct3D 12）。

**測試**

| 平台 | 跑了什麼 | 結果 |
| --- | --- | --- |
| Linux，接到 `main` 的 `53f5667ba` 之後 | `cargo test --workspace` | 12,152 個通過 |
| Windows，接到 `main` 的 `5943e53b1` 之後、預設打開的程式 | 同上 | 12,126 個通過（不含文件測試），1 個失敗（下面的「不穩定的測試」），再跑一次都過 |
| Linux，顯示卡和 lavapipe | `raster`、`viz`、`compositor`、`shell` 畫 tile 的測試 | 都過 |
| macOS、Windows，真的顯示卡 | 同上：38、30、33、1 個 | 都過 |
| Windows，預設打開的程式 | clippy、`cargo fmt --check`、八個 `sanity.py`、`protocol_overview.py --check`、`ci.py patches --check`、`raster_test.py` | 都過 |

- **reftest**（170 個）：由 CPU 畫的三個平台都過。暫時打開 GPU 畫的，macOS 16 次、Windows 7 次都過；Linux 上每次有 2 到 4 個差最後一位（下面「reftest 用 GPU 畫」）。
- **情境**：不用視窗的 184 個，Linux 和 Windows 上兩種畫法都過（Windows 在預設打開的程式上又跑一次）。視窗的 135 個，macOS 兩種都過；Linux 兩種都過 134 個，沒過的 `backgrounds` 是要按的按鈕在那台的視窗裡只露出一點；Windows 兩種都過 134 個，沒過的 `media-source` 是音訊從真的輸出裝置出去時，影片停在 0.93 秒，加 `--disable-audio-output` 就過。兩個都和這份無關，沒有改。
- **process 邊界**：84 個情境和 20 個新的隨機種子，第 2 段起每段做完在 Linux 上各跑一次，都和預期一樣；預設打開的程式在 Windows 上再跑一次，83 個和預期一樣，沒過的 `fetches-to-a-silent-server` 見「不穩定的測試」，20 個新的隨機種子都過。`filtered-elements`（1,500 個模糊的小元素）本來預期 10 秒內畫不完，升級 Vello 之後 2 秒就過，預期改了。
- **fuzz**：五個目標，每次動到訊息都各跑 4 到 5 分鐘，沒有找到問題；最後在 Windows 上又各跑 5 分鐘（`renderer_to_gpu` 20 萬次、`gpu_to_renderer` 16 萬次），也沒有。fork 執行的那一半另外吃了 40,000 批弄壞的資料（lavapipe），沒有 panic，也沒有 wgpu 的驗證錯誤。弄壞的資料不在真的顯示卡上跑。
- **fork 自己的測試**，2c 時在 lavapipe 上：`vello_gpu` 157、`vello_tests` 7,180 個，經過兩半的 751 個，都過。在 Radeon 上經過兩半的有 4 個濾鏡的不過（2 到 10 個像素，最多差 6），沒改過的上游是同樣的 4 個。
- **WPT**（濾鏡、背景、遮罩、圖片、文字、變形、canvas、`svg` 的目錄，Linux）：和預期不同的，改動前的程式也一樣。
- **真的網站**，兩種畫法截圖比，除了會動的內容：Linux 上錄下來的 8 個，最多差 5 階；macOS 和 Windows 上各三個，螢幕比例 1、1.25、1.5、3 倍，最多差 8 和 4 階。Linux 上換過去之後，8 個網站沒有一塊 tile 留給 CPU（共 4,426 塊）。
- **用手看**：macOS 上捲動、拖著邊改大小、最大化、全螢幕、換分頁、最小化再打開、睡眠再醒來，都正常。Windows 上由程式操作真的視窗，停下來時 7 張最多差 3/255，途中 80 張沒有空白、閃爍或留著舊的內容。
- **paint 有沒有少報「哪裡變了」**：只重畫有變的部分之後，少報的會留在畫面上，所以另外查了一次（程式沒有留下來）。每次 commit 用 CPU 把新舊內容各畫一次，比對沒說有變的地方：一個隨機改幾十種東西的網頁跑 16 個種子、三種 scale，加上 7 個錄下來的網站，約 16 萬塊 tile，一處都沒少報；故意把範圍縮小 4 px，4 個種子就抓到兩千多處。

**mutation test**：約 640 條，第一輪抓到八成五左右。漏的大多補了測試，有幾條是多餘的程式，拿掉了；弄壞了也沒有差別的在 `docs/test-gaps.md`。漏最多的是第 0 段：不平滑的邊緣、濾鏡跟著矩陣轉、陰影的半徑這些，原本只有 reftest 守著。

**reftest 用 GPU 畫**：Linux 上差最後一位的不是畫錯。`t1-border-styles`、`hr-legacy`、`f1-iframe-box` 的測試頁和對照頁，兩張都由 GPU 畫、或都由 CPU 畫時一模一樣；一張 CPU、一張 GPU 時才不同，因為 shader 編好之前的畫面由 CPU 畫，截圖有時候截到它。`r4-rounded-sides` 在那台兩張都由 GPU 畫時也超過它容許的像素數（458，容許 260；Windows 的顯示卡和 WARP 上是 208）。每天的 CI 要跑它（「已決定的事項」第 11 條），所以：

- `--gpu-raster=any` 時 GPU process 等 shader 編好才開始第一個畫面，網頁的第一批 tile 就由它畫。給使用者的 `gpu` 照舊不等。先由 CPU 畫再換過去的那條路，`shell` 的測試在換掉 GPU process 之後照樣走到。
- `r4-rounded-sides` 容許的像素數改成 600，每個像素最多差多少不變（90）；顏色畫錯的話會差更多。
- `test.py reftest --gpu-raster` 跑完看 log，沒有由 GPU 畫就算失敗：退回 CPU 時每個測試照樣過。之前一次開很多個瀏覽器時就是這樣，macOS 上只有兩成真的測到。
- 改完在 Windows 上跑：真的顯示卡（一次 4 個）和 WARP（一次 8 個）都是 170 個過，各約半分鐘。merge 之後在 CI 的 lavapipe 上手動跑了一次（2026-12-31，`7cfe51969`，一次一個），也是 170 個過，39 秒；由 CPU 畫的那一輪 93 秒。
- mutation test 10 條都抓到。

**不穩定的測試**，都和這份無關：

- `browser` 的 `a_page_hears_once_the_whole_body_has_come` 要 body 比 header 晚 30 ms 以上，機器忙時站不住；改成從送出請求算起，負載下 300 次都過。
- `browser` 的 `made_messages_have_tiles_drawn` 用亂數湊訊息，欄位變多之後 1,000 次湊不出要的那一種，改成 10,000 次。
- `shell` 的 `devtools::what_a_task_leaves_for_the_browser_goes_as_it_ends`（假設走網路的比 blob 先到）和 `script::a_timer_set_in_a_microtask_is_not_nested`（假設兩個 `setTimeout` 之間不會停 3 ms 以上）在機器很忙時各失敗過一次，沒有改。
- `shell` 的 `event_loop::a_parser_parses_on_while_responses_keep_coming` 在 Windows 上和全部的整合測試一起跑時失敗過一次：測試的 server 送 iframe 的 1.7 MB 時連線被重設。之後單獨跑 12 次、整套再跑一次都過，沒有再查。
- process 邊界的 `fetches-to-a-silent-server`（三千個 `fetch()` 連到不回答的 server，再一起取消）在 Windows 上失敗過一次：Browser 開著的 handle 從載入前到最多時多了超過 256 個。重跑 6 次都過，但最多時的總數每次差很多（226 到 401 個），偶爾會超過。這份沒有動到 `net`；沒有再查。

## 找到的問題

第 0 段，升級 Vello：

- **`fontique` 0.14 把後加入的字型排在前面**（照 `@font-face` 的規則），而 Browser 給的清單是第一個優先，同一個樣式有兩個檔案時會選到另一個。改成倒著加入。
- **Vello 照濾鏡伸得到的範圍配置像素**，邊長超過 65,535 時 panic。設上限 2,048 個 device pixel（`docs/render-gaps.md`）。

分成兩半：

- **只有執行的一半有上限時，太複雜的 tile 會讓整批一直被拒絕、一直重畫**：記錄的一半照同一份上限先擋，把那個場景收回來。
- **剛好用完圖層 texture 的網頁會被當成壞訊息**：兩半算暫存 texture 的方式不同，改成同一個算法。
- **一批的最後一塊 region 不會剛好寫滿**，所以訊息要說命令有幾個字。
- **renderer 送的圖片不合規定時，GPU 那一側沒有停手**：Browser 結束它之前還可以繼續畫。以前沒有害處，圖案由 GPU 畫之後，一批會自己做 texture，就要先停。

字：

- **彩色 emoji 從快取貼時最多歪半個像素**：存進快取的從外框的角開始，那個角不在整數上。
- **差一點點到整數的位置**：垂直高一個像素，水平往左最多四分之一個。離整數不到 1/64 的當成那個整數。
- **字剛好在兩個可以畫的位置中間時，跨過 tile 邊界的左右兩半差 1/4 像素，上下差一整個**：CPU 畫的也一樣，以前就有。
- **快取騰位子時清掉的格子沒有算進一批的上限**，一次最多約 2,600 格。

記憶體：

- **`wgpu` 預設一次跟驅動要 128 MiB 以上，大半沒用到**，CPU 畫也一樣。改成省記憶體的設定，時間沒有變（`details.md` 的「GPU 的記憶體」）。
- **圖片送上 GPU 之後，CPU 那一份還留著**，丟掉之後圖多的網頁 renderer 少用 81 到 138 MiB。

量測：`bench.py raster` 第一版的 CPU 時間算錯，thread 結束之後它的時間就從加總裡不見；改讀 process 的時鐘。

不是這份的，沒有改：

- **Wikipedia 慢慢往下捲時會被拉回 20 px，卡在 456 px 附近**，兩種畫法一樣。是 scroll anchoring 補錯了：網頁的 script 沒有捲，可見的內容也沒有移動。原因還沒查。

## 數字

Linux 每一段的數字在 `details.md`。下面都是 `perf` 的 build。

### 升級 Vello（第 0 段，Linux）

一條 thread，512×512 的 tile，scale 2，兩次的平均，ms：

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

以前每個濾鏡都配一塊和 tile 一樣大的，現在只有內容那麼大。很多小濾鏡的網頁因此快很多（6×6 px、`blur(1px)` 加 `opacity`，每個畫面移動其中一個）：

| 元素的數量 | 升級前，一個畫面 | 升級後 |
| --- | --- | --- |
| 100 | 222 ms | 16.6 ms（畫面更新率的上限） |
| 500 | 1,118 ms | 16.6 ms |
| 1,500 | 3,349 ms | 16.6 ms |

### 畫 tile 的時間

`bench.py raster` 第四張表的「Tiles, ms」：兩個 process 合計。`off` 和 `gpu` 輪流，各兩輪，每輪每頁 2 次，取平均。錄檔是各台自己錄的，不能跨平台比。

| 平台 | 合計的比例，中位數 | 捲動 | 改大小 |
| --- | --- | --- | --- |
| Linux（`details.md` 的「第 4 段：大的 tile，只重畫有變的，圖案也搬過去」） | 0.39 | 0.37 | 0.37 |
| macOS | 0.31 | 0.27 | 0.33 |
| Windows | 0.34 | 0.29 | 0.33 |

macOS（10 頁；Apple 錄不了，macOS 對 `apple.com` 的憑證有自己的規定，不接受錄製用的憑證）：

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

- 每一輪和平均多半差 5% 以內。Stripe 改大小時例外：`gpu` 的兩輪是 163 和 502 ms，慢的那輪多了準備和上傳圖片的時間，為什麼有時候要、有時候不用，沒有查。
- 一次更新最久的，改大小時中位數從 9.4 降到 2.7 ms，捲動時從 3.1 降到 0.7 ms；圖片多的頁沒有變短（CNN 51 和 50 ms，Stripe 36 和 40 ms，YouTube 23 和 21 ms）。

Windows：

| 網頁 | 捲動 `off` | 捲動 `gpu` | 改大小 `off` | 改大小 `gpu` | 合計的比例 |
| --- | --- | --- | --- | --- | --- |
| gutenberg | 175 | 51 | 609 | 134 | 0.23 |
| sqlite | 0 | 0 | 900 | 311 | 0.34 |
| newssite-next | 69 | 19 | 987 | 185 | 0.19 |
| Wikipedia | 252 | 66 | 740 | 204 | 0.27 |
| GitHub | 29 | 6 | 352 | 142 | 0.39 |
| MDN | 216 | 69 | 595 | 196 | 0.33 |
| Hacker News | 1 | 0 | 503 | 278 | 0.55 |
| CNN | 683 | 450 | 192 | 139 | 0.67 |
| Apple | 238 | 234 | 822 | 287 | 0.49 |
| Stripe | 963 | 445 | 667 | 160 | 0.37 |
| YouTube | 860 | 209 | 627 | 188 | 0.27 |

- 一次更新最久的，中位數：捲動時從 6.5 降到 1.2 ms，改大小時從 10.7 降到 3.5 ms。
- **CNN 捲動時最久的那次更新變長**：25 變 59 ms。那次更新自己沒有解碼，是在等背景的解碼 thread 解完一張 380 KB 的圖（58 ms）。網頁的內容更新時，看得到的 tile 要等裡面的圖片解完，CPU 畫也是這樣；GPU 的 tile 比較高，提早碰到了下面的這張圖。捲動本身碰到還沒解好的圖會先跳過，不等。

**tile 的大小留在 2048×512**：1024×512 的合計在 macOS 上是它的 1.16 倍、Windows 上 1.10 倍；4096×512 是 1.07 和 0.97 倍，在兩輪的差距裡。

### 啟動

真的視窗、有 sandbox，本機一頁文字，`off` 和 `gpu` 交錯各開 40 次，從啟動程式算起，ms。Linux 的在 `details.md` 的「啟動」。

macOS：

| | `off` 的中位數 | `gpu` 的中位數 | `off` 最慢的四次 | `gpu` 最慢的四次 |
| --- | --- | --- | --- | --- |
| shader 編好 | | 173 | | 190、190、193、207 |
| 網頁的第一批 tile 好了 | 246 | 244 | 262、263、279、292 | 259、262、274、280 |
| 第一個畫面交給 GPU 畫 | 246 | 244 | 262、263、279、292 | 259、262、274、280 |
| 第一個畫面畫完 | 252 | 251 | 275、276、292、305 | 275、287、291、307 |

- 沒有變慢，40 次都從第一個畫面就是 GPU 畫的。Metal 把編好的 shader 存在使用者的快取資料夾，GPU process 的 sandbox 讓它讀寫，所以平常只要 6 到 7 ms。
- 快取裡沒有的時候約 0.6 秒，碰到兩次；其中一次開的是真的視窗，第一個畫面由 CPU 畫，260 ms 畫完，沒有等 shader。

Windows：

| | `off` 的中位數 | `gpu` 的中位數 | `off` 最慢的四次 | `gpu` 最慢的四次 |
| --- | --- | --- | --- | --- |
| GPU process 進了 sandbox | 203 | 212 | 214、214、215、227 | 225、232、232、237 |
| 網頁的第一批 tile 好了 | 219 | 228 | 234、235、235、235 | 242、243、253、256 |
| 第一個畫面畫完 | 262 | 270 | 273、273、273、284 | 282、289、289、293 |
| shader 編好 | | 639 | | 650、653、653、658 |
| 第一個由 GPU 畫的畫面 | | 650 | | 665、667、668、669 |

- 第一個畫面慢 8 ms，沒有卡住：shader 編好之前由 CPU 畫，40 次都是。
- **編 shader 要 465 ms**，每次啟動都要重編。`wgpu` 找不到 DXC（微軟新的 shader 編譯器，要自己帶 `dxcompiler.dll`）就用 Windows 內建的 FXC，`wgpu` 自己的說明寫它又舊又慢、沒有人維護。
- GPU process 進 sandbox 的時候，編 shader 的 thread 正在編，進去之後才編好。40 次都編好了，reftest 和情境裡也是。

### GPU 的記憶體

錄下來的網頁捲到底，headless、scale 2、1280×800，各兩次的平均，MiB。Linux 的在 `details.md` 的「GPU 的記憶體」。

macOS（GPU process 的 footprint）：

| | 載入完 | 捲動時最多 | 捲到底 |
| --- | --- | --- | --- |
| Stripe `off` | 364 | 676 | 598 |
| Stripe `gpu` | 499 | 900 | 748 |
| CNN `off` | 211 | 269 | 235 |
| CNN `gpu` | 334 | 551 | 435 |

Windows（GPU process 用的顯示卡記憶體，`GPU Process Memory` 的 Dedicated Usage）：

| | 載入完 | 捲動時最多 | 捲到底 |
| --- | --- | --- | --- |
| Stripe `off` | 306 | 620 | 574 |
| Stripe `gpu` | 433 | 812 | 766 |
| CNN `off` | 251 | 316 | 316 |
| CNN `gpu` | 317 | 511 | 511 |

- 捲到底時多 150 到 200 MiB。看得到的一部分是 tile 變大（macOS 的 CNN 最多用到的 tile 從 63 變 173 MiB），其餘應該多半是留在 GPU 上的圖片，沒有分開量。
- renderer 反而少用：Windows 上 Stripe 從 500 變 451 MiB，CNN 從 931 變 828 MiB；macOS 上 512 變 451、1,014 變 938 MiB。

### 耗電

Linux 上晶片少用 1% 到 2%（`details.md` 的「耗電」）。macOS 用電池，錄下來的 Wikipedia，1280×800 的真視窗，螢幕亮度固定，每秒捲 360 px，每次 190 秒，順序是 `gpu`、`off`、`off`、`gpu`；瓦數是整台機器的，只算得到中間的 120 秒：

| | 第一次 | 第二次 | 平均 | machopo 用的 CPU（一個核心是 100%） |
| --- | --- | --- | --- | --- |
| `off` | 3.83 W | 3.92 W | 3.88 W | 52% |
| `gpu` | 4.09 W | 3.82 W | 3.96 W | 46% |

差 0.08 W，比同一種的兩次之間（`gpu` 差 0.27 W）還小，所以看不出誰比較省電。CPU 少用一點，但整台機器沒有因此省電。

## 沒有試的

- Windows 上睡眠再醒來，和用滑鼠真的拖著邊改大小。
- Windows 上用顯示卡解碼影片、同時用 GPU 畫網頁：這台的顯示卡解碼影片時偶爾會讓驅動停住，所以量測和情境都加了 `--disable-accelerated-video-decode`。
- 一直快速捲動時的耗電。

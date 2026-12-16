# RFC 0222 的進度：給 Viz 的像素

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-16
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0 `bench.py ipc` 加 canvas 的 case，量今天的 machopo 和 Chrome | ✅ | 2026-12-16 |
| 1a canvas 一律畫進 tile：拿掉 `canvas_layer`、`TextureLayer`、`create_from`；canvas 相關的 reftest 和 WPT | ✅ | 2026-12-16 |
| 1b tile 拿不到 region 時等；`CreateSharedImage` 的像素跨 process 只能是 region、最多一塊 tile；送的結果不丟 | | |
| 1c headless 的 process renderer 給 shared image；拿掉帶在 frame 裡的像素 | | |
| 2a 預算一個 process 一份（renderer 和 Viz） | | |
| 2b Viz 拒絕：超過 process 的上限是壞訊息；合計滿了、GPU 配不出來時 context lost | | |
| 2c `CompositorFrame` 的手寫 `impl MaxWireLen`，`viz.rs` 的 `legacy_unbounded` 到 0 | | |
| 2d 量和驗收、收尾 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| canvas 畫進它所在的 layer，不論大小、樣式 | `cargo test -p paint --test it layerize::a_canvas`；`cargo test -p renderer --lib a_canvas_is_painted_into_the_layer_it_is_in` |
| 畫過的 canvas（包括 `transferControlToOffscreen()` 的）重畫它蓋到的 tile | `cargo test -p renderer --lib a_drawn_canvas_is_painted_again_in_its_layer`；`cargo test -p shell --test it canvas::drawn_again_once_shown` |
| 很多 canvas 每個畫面重畫，renderer 不被結束 | `python3 scripts/test.py boundary canvases-every-frame` |
| 8,192² 的 canvas 每個畫面重畫，畫得出來 | `python3 scripts/test.py boundary canvas-of-8192-every-frame` |
| 一個畫面重畫一個 canvas：和重畫一塊 tile 一樣的訊息和複製 | `cargo test -p shell --test it hot_paths::a_canvas_drawn_ten_frames` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 0：`bench.py ipc` 的兩個 canvas case（2026-12-16，Linux）

- **新的 case**（`scripts/bench/ipc/ipc.py`）：
  - `canvases-shown-small`：8 個 2,048² 的 canvas 顯示成 32 px；
  - `canvas-one-to-one`：一個 1,200×900 的 canvas，1:1 蓋滿視窗；
  - 每個畫面把每個 canvas 畫成一個隨機色相的漸層，每次 30 個畫面，量 ms／畫面。
  - 頁面在第一次計時前多送一個標記。工具在收到標記時和收到結果時，各讀一次整棵 process 樹的 CPU（Linux 的 `/proc`），報告多一列「CPU ms」／畫面。
  - 頁面自己檢查：每個畫面都在前一個之後；最後（不計時）讀回中間的一點，不能是透明或全黑。
- **工具的改動**（`scripts/bench/common.py`）：
  - `run_in_machopo` 和 `run_in_chrome` 多一個 `marked` 參數。
  - `take_marked`：第一個送來的是標記才讀 CPU。頁面在標記之前就失敗時，送來的直接當成結果，不會等到逾時。
  - 錯誤訊息和以前一樣。
- **量測工具自己的測試**（`python3 scripts/bench/ipc/ipc_test.py`，27 個，都通過，含 Chrome）：
  - 頁面和大小；只有 canvas 的 case 有標記；頁面送的標記和工具認的一樣。
  - 每畫面 CPU 的算法。兩邊的 run 都照 case 帶不帶標記，畫面數是 `ITERATIONS × FRAMES`。
  - `/proc` 的讀法：名字裡有空白和括號的、不在樹底下的、stat 被截短的；也讀這個 process 自己的。
  - 報告的 CPU 列：有一次 run 沒讀到時沒有這一列。
  - machopo（renderer 是 process 和 thread 兩種）和 Chrome 跑兩個 case，都量到 CPU。
  - canvas 沒畫、頁面在標記之前就失敗、畫面沒有往前，各自是錯誤。
- **不穩定的測試，找到原因並修好**：
  - 第一次跑 mutation test 時，「原本的程式」那一輪的 `test_each_case_in_machopo` 失敗。連跑 20 次失敗 5 次，每次都是 CPU 量到 0。
  - 原因：測試的 canvas case 原本每次只有 3 個畫面，計時的 6 個大約 100 ms；`/proc` 的 CPU 以 1/100 秒為單位。小 canvas 每個畫面最少用 1.5 ms CPU（兩邊各量 8 次），6 個畫面約 9 ms，可能被算成 0。
  - 不是少算了 process：renderer 是 Browser 的子 process，CDP 列出的兩個 process 都在樹裡。
  - 改成每次 30 個畫面（計時的 60 個，CPU 最少約 90 ms）之後，連跑 20 次都通過。
- **mutation test**（`test.py mutate`，22 個，全部抓到）：
  - 頁面的測試抓到：harness 沒有放標記的地方；沒有 case 有標記；每個 case 都有標記；標記放在暖機之前。
  - `ResultTests` 抓到：CPU 用秒；沒有畫面數；只除以一次 iteration 的畫面；Chrome 一律有標記；machopo 不帶標記。
  - `ReportTests` 抓到：有 run 沒讀到 CPU 也出 CPU 列；CPU ms 當成越多越好。
  - `CpuTests` 抓到：`/proc` 的 stat 從第一個 `)` 讀；只算 user time；只算根 process；截短的 stat 照讀；沒有除以 tick。
  - 真的跑瀏覽器的測試抓到：
    - 第一個送來的一律當成標記（頁面在標記之前失敗時要等到逾時，62 秒才失敗）；
    - 收到結果時沒讀 CPU；
    - Chrome 和 machopo 的 runner 不收標記。
  - canvas 的錯誤測試抓到：不檢查讀回的 canvas；不檢查畫面有沒有往前。
  - 沒有放進去的：每個畫面的時間是一次 iteration 除以 `FRAMES`，測試只看有沒有數值，守不住這個除法。這次 1:1 量到 16.7 ms，和 60 Hz 對得上。
- **其他工具的測試**（`common.py` 的 runner 它們也用）：
  - `blink_perf_test.py`：46 個，1 個跳過（只在 Windows 跑的）；`census_test.py`：5 個。都通過。
  - `speedometer_test.py`：150 個，1 個失敗。這是 RFC 0205、0211 記過的：探測頁預期 machopo 沒有 CSS nesting，但 RFC 0163 已經加了。和這份無關。
- `sanity.py docs` 通過。
- **基準**（`python3 scripts/bench.py ipc --cases canvases-shown-small,canvas-one-to-one`，3 次輪流）：
  - 版本：machopo `b5e06ec7`（perf），Chrome for Testing 152.0.7977.82。
  - CPU 每次 run 只有一個值，3 個值算不出區間，只寫中位數。
  - 和寫 RFC 時用另一支腳本量的一致（`details.md` 的「canvas 當 layer 和畫進 tile（第 1 條）」的「今天」那一欄）：`small8` 21.9 fps（45.7 ms）、67.7 CPU ms；`viewport` 4.8 CPU ms。
  - 第 2d 段驗收時，用 `--against` 和這一段的 commit 在同一台機器上輪流跑，不直接比這裡的數字。

  | Case | 單位 | machopo | Chrome | machopo ÷ Chrome |
  | --- | --- | --- | --- | --- |
  | `canvases-shown-small` | ms／畫面 | 45.2（45.1–45.2） | 28.1（28.0–28.1） | 1.61 |
  | `canvases-shown-small` | CPU ms／畫面 | 67.1 | 29.2 | 2.30 |
  | `canvas-one-to-one` | ms／畫面 | 16.7（16.7–16.7） | 16.7（16.7–16.7） | 1.00 |
  | `canvas-one-to-one` | CPU ms／畫面 | 4.67 | 3.87 | 1.21 |

### 1a：canvas 一律畫進 tile（2026-12-16，Linux）

- **拿掉的**：
  - `paint`：`CanvasLayer`、`PendingLayer::canvas`、`canvas_layer` 和 `layerize` 的 `max_texture_size` 參數；
  - `compositor`：`TextureLayer`、`LayerImpl::Texture`、`SnapshotPixels`、`SharedImages::create_from`；
  - `renderer`：canvas 的 texture 換快照（`swap_canvas_textures`、`FrameView::take_canvas_textures` 的 span）；快照的「不透明」只剩 `dom` 匯出 bitmap 時用，renderer 不再帶著。
- **改的**：`FrameView::canvases_drawn` 一律把 canvas 標成要重畫、要 paint：它的 item 換成新的快照，raster invalidation 只蓋 canvas 的範圍。`transferControlToOffscreen()` 的 canvas 也走同一條路（`apply_placeholder_frames` 記成畫過）。
- **測試**：
  - `paint` 的 `layerize`：
    - canvas 當 layer 的 4 個測試換成 2 個：`a_canvas_is_painted_into_the_layer_it_is_in` 在 8 種樣式下（沒有、opacity、blur、平移、斜切、放大、縮成 0、圓角的 overflow）只有一個 layer、在 root 的 effect 和 transform；`a_canvas_in_a_scroller_layer_is_painted_into_it`。
    - 原本用 canvas 當「能自己帶 clip 的 layer」的 4 個 clip 和 effect 的測試改用捲動容器，預期不變、都通過。先試過換成 out-of-process 的 iframe，不行：remote frame 的 layer 帶不了非軸對齊的 clip（`layer_can_bear`），`an_effects_group_is_around_its_layers_clips` 得到多一個 `AxisAlignment`。
  - `compositor`：拿掉 texture layer 的 5 個測試和 `create_from` 的 1 個。
  - `renderer`：`compositing` 的 3 個 canvas 測試換成 `a_canvas_is_painted_into_the_layer_it_is_in`（一般的、超過 `MAX_TEXTURE_SIZE` 的、轉 10 度的、壓扁的，都是 picture layer 裡的一個 `DrawImage`）；`frame_view` 的測試改名 `a_drawn_canvas_is_painted_again_in_its_layer`，看重畫的範圍只有 canvas。
  - `shell`：
    - 新的 `canvas::drawn_again_once_shown`：一般的 canvas 和 `transferControlToOffscreen()` 的 canvas 在 load 時畫紅色；按一下（headless 在載入的畫面畫出來之後才送輸入）畫綠色，畫面上是綠色。
    - 新的 `hot_paths::a_canvas_drawn_ten_frames`：每個畫面重畫一個 100×100 的 canvas，和 `ten_frames` 一樣每個畫面 5 則、像素複製 1 次。`docs/hot-paths.md` 加了這一列。
    - `limits::a_canvas_too_big_for_a_texture` 沒改，現在兩種寬度都畫進 tile。
  - 量測工具：`speedometer_test.py` 的 span 清單拿掉 `FrameView::take_canvas_textures`。
  - 7 個 reftest 的標題和註解原本寫 canvas 是 layer，改成現在的行為；預期結果不變。
- **壓力測試**（`test.py boundary`，`ci` profile）：
  - `canvases-every-frame` 的預期改成通過（原本是 renderer 的佇列滿、被結束，intermittent）：Browser 長了 3 MiB，renderer 1,672 MiB。macOS 原本的預期（Browser 的記憶體超過上限）一起拿掉：原因是 Viz 收了 24 張快照，現在只收 tile。這一段沒有在 macOS 上跑。
  - 新的 `canvas-of-8192-every-frame`：一個 8,192² 的 canvas 每個畫面畫一次漸層，30 個畫面。通過：Browser 長了 9 MiB，renderer 1,392 MiB。之前這個大小是 layer，快照 256 MiB，超過一則訊息的上限，畫不出來。
  - Chrome（`--browser chrome`）兩個都通過：8,192² 的 renderer 1,188 MiB；24 個的 1,704 MiB。
  - 8,192² 的 renderer 多的記憶體：raster 第一次用一張快照時把它整張複製成 pixmap（`raster/src/vello_backend.rs` 的 `decoded`），每個畫面一張新的快照就多 256 MiB。寫 RFC 時的實測已經看到這次複製（`details.md` 的「canvas 當 layer 和畫進 tile（第 1 條）」），是選 C 時算進去的代價。
- **reftest 和 WPT**：
  - machopo 自己的 reftest 全部跑（`python3 scripts/test.py reftest`）：168 個都和預期一樣，沒有非預期的通過。
  - WPT 的 `html/canvas/` 和 `html/semantics/embedded-content/the-canvas-element/`：1,539 個測試（3,379 個檢查），都和預期一樣，1 個是停用的。
- **不穩定的測試，找到原因**（都是計數或時間窗的假設在極端負載下不成立，不是多送了訊息）：
  - 方法：24 個核都跑忙迴圈，同時跑 `shell` 的 `canvas::`、`hot_paths::`、`limits::`（32 個），各 3 次。
  - 新的測試原本數「載入後畫了 3 個畫面」（紅、綠、拿掉 `reftest-wait`），加壓時每次只數到 2：
    - `frames_drawn_after_load` 從「收到 `DidFinishLoad` 之後要的那個畫面」之後算起；
    - 負載下這個來回比頁面等的兩個 rAF 慢，紅色那一個畫面就不在數裡。
    - 改成用輸入排先後，不數畫面：headless 在載入的畫面畫出來之後才送輸入。改了之後加壓 3 次都通過。
  - `canvas::a_draw_asks_for_a_frame`（原本就有）：加壓時 3 次裡壞 2 到 3 次，載入後只數到 1 個畫面，要 2 個。
    - 把第二個 timer 從 600 ms 拉到 3 秒還是 1 個，所以不是兩個畫面合併，是 100 ms 的那一畫落在 load 的那個畫面裡。
    - 和這一段無關：load 的那個畫面裡還沒有 canvas 的內容。
    - RFC 0109 記過它在加壓時 453 次壞 3 次（那時是多一個畫面）。
  - `hot_paths::ten_frames`（原本就有，沒有 canvas）：加壓時多數到一次 `SharedImagePixelsReturned` 和 `ipc::CopyFromSharedBuffer`，是時間窗開始之前那個畫面的 tile，GPU thread 晚了才複製。
  - 新的 `hot_paths::a_canvas_drawn_ten_frames`：加壓時多 1 到 2 個 `DidNotProduceFrame`（和多的 `BeginFrame` 或少的 `SubmitCompositorFrame`）：main thread 趕不上一個 vsync，Viz 多送了一個 `BeginFrame`。
  - 不加壓時同一組連跑 5 次都通過。第一次跑時 `a_draw_asks_for_a_frame` 和 `ten_frames` 壞過一次，那時同時在跑 `sanity.py`。
- **mutation test**（`mutate-1a.toml`，5 個，全部抓到）：
  - `renderer` 的 `a_drawn_canvas_is_painted_again_in_its_layer` 抓到：畫過的 canvas 沒有標成要重畫；沒有要 paint；留著舊的快照。
  - `shell` 的 `canvas::drawn_again_once_shown` 抓到：沒有標成要重畫（載入的畫面上 canvas 是白的，手動套一次確認原因）；`transferControlToOffscreen()` 的 canvas 沒有快照。
- `sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs 都通過。
- **情境**：畫面上看不出差別，用現有的：`python3 scripts/test.py scenarios canvas offscreen-canvas`（`canvas`、`canvas-animation`、`offscreen-canvas`）都通過。
- **量測工具的測試**（拿掉了一個 trace 的 span）：`blink_perf_test.py` 46 個（1 個跳過）、`census_test.py` 5 個通過；`raster_test.py` 的兩個和 `speedometer_test.py` 的一個失敗，和 RFC 0205、0211 在 `main` 上記的同樣三個，和這一段無關。
- **量測**（`python3 scripts/bench.py ipc --cases canvases-shown-small,canvas-one-to-one`，3 次輪流；machopo 是 `34f7378a` 加上這一段沒 commit 的改動，`perf`）：和第 0 段的基準在同一台機器上，但不是輪流跑的；正式的比較在第 2d 段用 `--against`。
  - 顯示得小的：每個畫面 45.2 → 38.8 ms，CPU 67.1 → 48.3 ms（少 28%）。Chrome 28.8 ms、30.2 CPU ms。
  - 1:1 的：照樣 60 fps（16.7 ms），CPU 4.67 → 6.93 ms（多 2.3 ms，多的是 compositor 重新 raster canvas 蓋到的 tile，和快照第一次被 raster 用時整張複製）。Chrome 3.83 CPU ms。
  - 和寫 RFC 時的實測一致：C 在顯示得小的少 28–29%，1:1 多 2.4–3.1 ms。

  | Case | 單位 | machopo | Chrome | machopo ÷ Chrome |
  | --- | --- | --- | --- | --- |
  | `canvases-shown-small` | ms／畫面 | 38.8（38.7–38.8） | 28.8（28.7–29.0） | 1.35 |
  | `canvases-shown-small` | CPU ms／畫面 | 48.3 | 30.2 | 1.60 |
  | `canvas-one-to-one` | ms／畫面 | 16.7（16.7–16.7） | 16.7（16.6–16.7） | 1.00 |
  | `canvas-one-to-one` | CPU ms／畫面 | 6.93 | 3.83 | 1.81 |
- **其他測試**：
  - `cargo test -p paint -p compositor -p renderer -p viz -p protocol`：都通過（paint 12 + 400、compositor 208、renderer 299、viz 175 等）。
  - `cargo test -p shell --test it -- canvas:: hot_paths:: limits::`：32 個都通過。
  - `cargo fmt --check`；`cargo clippy -p paint -p compositor -p renderer -p viz -p protocol -p shell --all-targets -- -D warnings`（`PaintArtifactCompositor` 少了一個欄位之後，`Default` 改成 derive）。

# RFC 0222 的進度：給 Viz 的像素

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-16
- 完成日期：2026-12-17
- 驗證平台：Linux（Fedora 45，Ryzen AI 9 HX 370，24 核、62 GiB），Rust 1.99.0；macOS 和 Windows 沒有跑

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 0 `bench.py ipc` 加 canvas 的 case，量今天的 machopo 和 Chrome | ✅ | 2026-12-16 |
| 1a canvas 一律畫進 tile：拿掉 `canvas_layer`、`TextureLayer`、`create_from`；canvas 相關的 reftest 和 WPT | ✅ | 2026-12-16 |
| 1b tile 拿不到 region 時等；`CreateSharedImage` 的像素跨 process 只能是 region、最多一塊 tile；送的結果不丟 | ✅ | 2026-12-16 |
| 1c headless 的 process renderer 給 shared image；拿掉帶在 frame 裡的像素 | ✅ | 2026-12-16 |
| 2a 預算一個 process 一份（renderer 和 Viz） | ✅ | 2026-12-17 |
| 2b Viz 拒絕：超過 process 的上限是壞訊息；合計滿了、GPU 配不出來時 context lost | ✅ | 2026-12-17 |
| 2c `CompositorFrame` 的手寫 `impl MaxWireLen`，`viz.rs` 的 `legacy_unbounded` 到 0 | ✅ | 2026-12-17 |
| 2d 量和驗收、收尾 | ✅ | 2026-12-17 |

## 驗收

### canvas 畫進 tile

| 項目 | 怎麼驗證 |
| --- | --- |
| canvas 畫進它所在的 layer，不論大小、樣式 | `cargo test -p paint --test it layerize::a_canvas`；`cargo test -p renderer --lib a_canvas_is_painted_into_the_layer_it_is_in` |
| 畫過的 canvas（包括 `transferControlToOffscreen()` 的）重畫它蓋到的 tile | `cargo test -p renderer --lib a_drawn_canvas_is_painted_again_in_its_layer`；`cargo test -p shell --test it canvas::drawn_again_once_shown` |
| 一個畫面重畫一個 canvas：和重畫一塊 tile 一樣的訊息和複製 | `cargo test -p shell --test it hot_paths::a_canvas_drawn_ten_frames` |
| 很多 canvas 每個畫面重畫，renderer 不被結束 | `python3 scripts/test.py boundary canvases-every-frame` |
| 8,192² 的 canvas 每個畫面重畫，畫得出來 | `python3 scripts/test.py boundary canvas-of-8192-every-frame` |

### 像素只走 region

| 項目 | 怎麼驗證 |
| --- | --- |
| tile 拿不到 region 時等，等到 region 空出來、給了一塊或通道結束 | `cargo test -p ipc --test it shared_buffer::a_writer_waits_for_a_region` |
| `CreateSharedImage` 的像素跨 process 只能是 region、最多一塊 tile | `cargo test -p ipc --test it shared_buffer::a_buffer_that_crosses_in_a_region_crosses_in_nothing_else`；`cargo test -p browser --test it -- renderer_process::what_viz_is_sent_that_cant_be_right_ends_its_renderer renderer_process::a_process_that_sends_what_no_renderer_does_is_killed` |
| Viz 跟不上時 Browser 這一側在路上的像素不超過 region 的池子 | `python3 scripts/test.py boundary canvases-past-the-regions-every-frame` |

### frame 不帶像素

| 項目 | 怎麼驗證 |
| --- | --- |
| frame 不帶像素：resource 都是 client 建的 shared image，最多一張 texture 的大小 | `cargo test -p protocol --lib a_resource_is_at_most_a_textures_size`；`cargo test -p viz --lib a_shared_image_of_a_lost_device_isnt_drawn_till_made_again` |
| Browser 的 UI 的 tile 也是 shared image，緩衝區 Viz 用完就回到池子 | `cargo test -p shell --test it browser_view::the_toolbar_draws_its_tiles_in_the_buffers_viz_gives_back` |

### 預算照 process

| 項目 | 怎麼驗證 |
| --- | --- |
| 一個 process 的 local root 共用 tile 的預算，看得到的跨 local root 先拿；藏起來的放掉 tile | `cargo test -p compositor --lib -- a_local_roots_visible_tiles_take_what_the_others_prepaint two_local_roots_share_the_tile_memory_visible_tiles_first a_hidden_local_root` |
| Viz 照 process 記 shared image，Browser 登記 sink 時說是哪個 process 的 | `cargo test -p viz --lib a_client_processs_sinks_share_its_limits`；`cargo test -p browser --test it -- two_same_site_iframes_share_process a_renderer_launched_again_has_a_frame_sink` |
| 一個 renderer 有很多 local root、各有每個畫面重畫的 canvas | `python3 scripts/test.py boundary canvases-in-frames-of-one-site-every-frame` |
| renderer 的 tile 張數不超過 Viz 的一半；同時到 deadline 的 local root（context lost 時等著 main frame 的）一個接一個分預算 | `cargo test -p compositor --lib -- tiles_with_pixels_are_no_more_than_the_image_limit local_roots_drawn_at_one_deadline_share_the_tile_memory commit_deadline_preempted_by_scroll_hide_and_context_lost` |

### Viz 拒絕

| 項目 | 怎麼驗證 |
| --- | --- |
| Viz 拒絕的 shared image：超過 process 的上限是壞訊息、只說一次；合計滿了或 GPU 配不出記憶體是 context lost，一個 process 一次，到它的 image 都刪掉 | `cargo test -p viz --lib -- a_client_process_past_its_limits_is_told_a_bad_message_once with_no_memory_a_client_process_loses_its_context the_thread_tells_a_client_of_an_image_not_made a_failure_for_an_image_made_again_is_the_old_ones`；`cargo test -p shell --lib headless_tells_a_client_of_a_shared_image_not_made` |
| renderer 聽到 Viz 說的：context lost 時整個 process 的 tile 重建，壞訊息時它被結束 | `cargo test -p browser --test it viz_tells_the_renderer_process_of_images_not_made` |

### `CompositorFrame` 的上限

| 項目 | 怎麼驗證 |
| --- | --- |
| `CompositorFrame` 的線材長度有上限（`check` 查的個數乘上各自的大小），一個 frame 最多 `MAX_RESOURCES` 個 resource；`viz.rs` 沒有 `legacy_unbounded` | `cargo test -p protocol --lib -- a_frame_at_every_limit_is_as_long_as_its_bound a_frame_has_so_many_passes_resources_quads_and_states_at_most`；`python3 scripts/sanity.py boundary` |

### 效率（目標 7）

`python3 scripts/bench.py ipc --cases canvases-shown-small,canvas-one-to-one --against 34f7378a`：和第 0 段的 commit 輪流各 3 次，每個 case 在新開的 machopo 裡先跑 2 次不計時、再計時 10 次；時間是一個版本所有的值的中位數（95% 區間），CPU 每次 run 一個值，寫中位數。machopo 是 `perf`，renderer 是自己的 process。

- 顯示得比 backing 小的 canvas：每個畫面 45.5 → 38.1 ms，CPU 少 29%，比之前少（目標是不比之前多）。
- 1:1 的 canvas：照樣 60 fps，CPU 每個畫面多 2.96 ms，在第 1 條量到的約 3 ms 以內（2.4–3.1 ms）。1a 做完時不是輪流量的，多 2.3 ms。
- 一個畫面重畫一個 canvas 的訊息和複製和重畫一塊 tile 一樣：`hot_paths::a_canvas_drawn_ten_frames` 數著（上面的「canvas 畫進 tile」）；重畫一塊 tile 的 `hot_paths::ten_frames` 沒有改，照舊通過。

| Case | 單位 | 第 0 段 | 現在 | 現在 ÷ 第 0 段 |
| --- | --- | --- | --- | --- |
| `canvases-shown-small` | ms／畫面 | 45.5（45.4–45.6） | 38.1（38.0–38.1） | 0.84 |
| `canvases-shown-small` | CPU ms／畫面 | 67.5 | 47.7 | 0.71 |
| `canvas-one-to-one` | ms／畫面 | 16.7（16.7–16.7） | 16.7（16.7–16.7） | 1.00 |
| `canvas-one-to-one` | CPU ms／畫面 | 4.77 | 7.73 | 1.62 |

### 切回分頁（「已決定的事項」第 8 條第 2 題）

藏起來的分頁放掉它的 tile，切回來時先 raster 看得到的才畫。量法（第 11 條第 2 題，一次性的腳本，沒有留）：

- machopo `--headless --scale 2`、視窗 1,280×800，載入 `bench.py raster` 的三個頁面；開一個空白分頁讓它藏起來 1.5 秒，再用 `Target.activateTarget` 切回去，每個頁面 10 次，兩個版本輪流各 2 輪（每個數字 20 次）。
- 量的是從送出 `Target.activateTarget` 到 Viz 的 log 第一次畫出這個分頁新的 frame（frame token 比切走之前的都新）：Chromium 的 `Browser.Tabs.TotalSwitchDuration3`、Firefox 的 `tabSwitchComposite` 量的也是這一段。headless 沒有 vsync，視窗裡再加上等下一個 vsync。
- tile 數是這段期間分頁的 compositor（`Compositor` thread）raster 的；Browser 的 UI 每次切換另外 raster 11 塊（分頁列），兩個版本一樣，不算。

| 頁面 | 第 0 段（`34f7378a`，藏起來不放掉） | 現在 | 現在 raster 的 tile |
| --- | --- | --- | --- |
| gutenberg | 2.1 ms（1.9–2.9） | 6.7 ms（4.9–7.8） | 34 |
| sqlite | 1.7 ms（1.2–2.2） | 13.6 ms（12.8–14.4） | 65 |
| newssite-next | 1.9 ms（1.6–2.3） | 13.7 ms（11.4–15.0） | 102 |

數字是中位數（最小–最大）。這台機器上三個頁面都在一個 60 Hz 的畫面（16.7 ms）以內；raster 的時間跟著畫面上的 tile 數和機器的速度走，慢的機器、高 DPI 的大視窗更久。


## 做過的檢查（2026-12-16 到 2026-12-17，Fedora 45）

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

### 1b：tile 等 region，`CreateSharedImage` 的像素只走 region（2026-12-16，Linux）

- **改的**：
  - `ipc`：
    - `Link::wait_region`：沒有空的 region 時向建 region 的一端要一塊（一次），等到有一塊空出來、給了一塊或通道結束。
    - 等的是 `Inner::freed`（`Condvar`，和池子同一把鎖）。叫醒它的有：`Writer` 還回來、`Released`、`Granted`、寫不出來或送不出去的訊息裡的 `Writer` 還回來、通道結束（`Out::over`）、IO thread 的端點 drop。
    - debug build 在端點的 `turn` 裡等會 panic。
    - 新的 `RegionBuffer`：送的一端只送自己寫的 region，收的一端只收 region。
  - `protocol`：
    - `CreateSharedImage.pixels` 換成 `RegionBuffer`：`viz.rs` 的 `legacy_unbounded` 14 → 13，`MESSAGES.md` 的大小改成 `region(256KiB)`。
    - `check_shared_image` 加上最多一塊 tile（`MAX_SHARED_IMAGE_BYTES`）的檢查。
    - `CompositorFrameSinkSender::take_region` 換成 `wait_region`，拿不到時回 `NoRegion`（同一個 process，或通道結束）。
  - `compositor`：
    - `SharedImages::take_buffer` 等 region；通道結束時回 `None`，那塊 tile 不畫（`Rastered::Gone`）。
    - 送的結果不丟：`Gone` 什麼都不做；`Refused` 在 debug 和 `ci` panic，release 記一行 error。
  - `renderer`：`render_thread` 接上 `wait_region`，少了一個 `let _ =`（`sanity.py` 的清單 10 → 9）。
  - `browser`：一開始給的 region 的長度改用 `MAX_SHARED_IMAGE_BYTES`。
- **測試**：
  - `ipc`（`shared_buffer::`）：
    - 新的四個 `a_writer_waits_for_a_region_till_…`：
      - `one_is_read`；
      - `one_is_granted`，包括剛好是上限長度的；
      - `one_is_given_back`，包括寫不出來和送不出去的訊息；
      - `the_channel_is_over`，包括 IO thread 的端點 drop。
    - 新的 `a_wait_for_a_region_that_cant_be_doesnt_begin`。
    - 新的 `a_region_isnt_waited_for_on_the_io_thread`（只在 debug）。
    - 新的 `a_buffer_that_crosses_in_a_region_crosses_in_nothing_else`：這幾種都送不出去：自己的位元組（0、4 和 100 KiB）、不是通道的 serializer、轉送別人寫的 region。收到放在訊息裡的位元組是壞訊息。
    - 等的 helper（`waiting`）改成：等的一方還沒要 region 就結束時，測試失敗。原因：第一次跑 mutation 時，「寫不出來的訊息不叫醒」沒抓到。測試把前一次等到的 `Writer` 當場 drop 了，下一個等的人沒有等就拿到。
  - `protocol`：
    - `a_shared_images_pixels_are_those_of_its_size` 加了超過一塊 tile 的（257×256、4,096×17）和剛好一塊的（256×256、1,024×64）。
    - `primitive_and_external_wire_bounds_match_ipc_codec` 加了 `RegionBuffer` 在訊息裡的長度。
  - `compositor`：
    - `shared_image` 的測試換成 `a_tile_is_drawn_in_a_region_of_the_channels_waited_for`、`a_message_to_a_viz_that_is_gone_is_let_go` 和 `a_refused_message_is_a_mistake`（只在 debug）。
    - `layer_tree_host_impl` 新的 `with_the_channel_to_viz_over_no_tile_is_drawn`。
  - `browser`（`renderer_process::`）：
    - 亂送的 renderer 多三種：shared image 的像素放在訊息裡的（通道當成壞訊息結束它）；長度和大小不合的、超過一塊 tile 的（兩種都是 `SharedImagePixels`）。
    - `a_renderer_process_out_of_shared_memory_waits_and_is_given_more`：原本是「複製進訊息、再要更多」，現在看等到的 tile 全部在共用記憶體裡。
- **壓力測試**（`test.py boundary`，`ci` profile）：
  - 新的 `canvases-past-the-regions-every-frame`：
    - 頁面：24 個 canvas 各在一個疊在一起、佔滿視窗的捲動容器裡（各是一個 layer），每個畫面都重畫，60 個畫面。
    - 每個畫面約 290 塊 tile（約 72 MiB），超過一個 renderer 能拿的共用記憶體（64 MiB）。
    - 通過：Browser 長了 32–33 MiB（三次），renderer 335–338 MiB。
    - Chrome（`--browser chrome`）：Browser 加 GPU process 長了 128 MiB，renderer 349 MiB。
    - 第一版頁面用 `will-change: transform` 讓 canvas 成為 layer，但 machopo 沒有這個 property，24 個 canvas 畫進了同一個 layer，每個畫面只有 12 塊 tile，trace 裡沒有等過。改成捲動容器之後才等到。
    - 記憶體上限用預設的 128 MiB：在路上的像素沒有被管住的話會超過。
  - 開 `MACHOPO_TRACE` 跑一次，tile 等了多久（renderer 的 `ipc::WaitRegion`，都在 compositor 的 thread 上）：
    - 4 秒裡送了 17,568 塊 tile，等了 3,357 次，合計 0.42 秒；
    - 中位數 14–150 µs（依 tile 的長度），最長 5.9 ms。
    - 這次 Browser 長了 185 MiB，多的是 trace 的緩衝區（不開 trace 時是 32 MiB）。
  - 原本的 `canvases-every-frame`、`canvas-of-8192-every-frame` 和 `compositor-heavy` 照樣通過：Browser 長了 4、10、12 MiB，renderer 1,673、1,392、3,345 MiB，和 1a 的一樣。
- **mutation test**：
  - `mutate-1b-ipc.toml`（20 個）：
    - 第一次跑停在「寫不出來的訊息不叫醒」沒抓到（原因見上面的測試）。
    - 補了之後全部跑：18 個抓到。其中 15 個讓測試卡住，到 120 秒被結束；3 個讓測試失敗。
    - 沒抓到的 2 個：
      - 「剛好是上限長度的等不開始」：補了 `one_is_granted` 裡剛好上限的那一段，重跑抓到。
      - 「每次醒來都再要一次」：要讓等的一方醒來時沒有放得下的 region、而且在下一塊來之前看完，測試排不出這個先後。記進 `docs/test-gaps.md` 的「只靠審查」。
  - `mutate-1b.toml`（9 個，全部抓到）：
    - `check_shared_image` 拿掉上限、上限多一行：被 `protocol` 的單元測試和 Browser 的 rogue 測試抓到。
    - `Refused` 不 panic。
    - 通道結束時還畫 tile：被 `shared_image` 和 layer 的測試抓到。
    - 等到的 region 不用。
    - renderer 的 sink 不等 region、compositor 用自己的緩衝區：被 `a_renderer_processs_tiles_go_to_the_gpu_in_shared_memory` 抓到。
  - 沒有放進 mutation 的：raster 時 tile 的長度不超過上限的 `debug_assert!`。tile 的大小固定，Browser 也照樣檢查，有 rogue 測試守著。
- **改了之後發現的**：`send_in` 的兩個 `freed()`（寫不出來、送不出去）看起來多餘，因為送訊息從頭到尾拿著池子的鎖，放進去的又在同一段裡還回去。但是訊息裡借出去的 `Writer`（`lend`）在送之前不是空的，失敗時才由 `unplace` 還回池子。所以兩個都要留著，README 照這樣寫。
- **`ipc` 和 Browser 的本機檢查**（改了 `ipc` 的等待和 Browser 收的訊息）：
  - `python3 scripts/test.py ipc miri`：
    - 核心和 data pipe 的 75 個通過，1 個略過；
    - 端點的 56 個通過，包括 `shared_buffer::` 新的等 region 的測試；
    - 實際花了約 1 小時。Miri 報的 8,837 秒是它自己模擬的時間。
  - `python3 scripts/test.py ipc fuzz`：4 個各 5 分鐘，沒有找到東西：`endpoint` 216 萬次、`frame` 1,057 萬次、`pipe` 69 萬次、`region` 83 萬次。
  - `python3 scripts/test.py browser fuzz`：2 個各 5 分鐘，沒有找到東西：`renderer_message` 21 萬次、`compromised_renderer` 6.8 萬次。
- **其他測試**：
  - `cargo test -p ipc -p protocol -p compositor -p viz -p renderer`：都通過。
  - `cargo test -p browser`：263 + 398 個都通過。
  - `cargo test -p shell`：1,070 + 125 + 14 個都通過；`hot_paths::` 的 18 個都沒有改預期，所以計數不變。
  - `sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs 都通過。
  - `cargo fmt --check`；`cargo clippy -p ipc -p protocol -p compositor -p viz -p renderer -p browser -p shell --all-targets -- -D warnings`。

### 1c：frame 不帶像素（2026-12-16，Linux）

- **先試的**：`shell::headless` 對 process 的 renderer 給 `gpu = None` 有沒有別的原因（「已決定的事項」第 3 條留下的問題）。只把它改成和 thread 的 renderer 一樣給 GPU，`cargo test -p shell --test it` 的 1,070 個都通過，沒有找到別的原因。
- **改的**：
  - `protocol`：
    - `TransferableResource` 拿掉 `pixels`，`shared_image` 改成一定有（不再是 `Option`），和 Chromium 的一樣只帶 mailbox。手寫的 `Debug` 跟著拿掉。
    - `CompositorFrame::check` 只查 resource 的大小不超過 `MAX_TEXTURE_SIZE`：`InvalidFrameSinkMsg::ResourcePixels` 改名 `ResourceSize`。
    - `viz.rs` 的 `legacy_unbounded` 13 → 12。`MESSAGES.md` 不變，因為 `SubmitCompositorFrame` 還有別的沒有上限的欄位。
  - `compositor`：
    - raster 一律畫進 `SharedImages` 給的緩衝區，做成 shared image。拿掉把像素複製進 frame 的那條路，和它用的 thread-local `TILE_PIXELS`（`sanity.py` 的允許清單跟著拿掉）。
    - `LayerTreeSettings.shared_images` 不再是 `Option`。預設是 process 內的 `SharedImages`，訊息不送到任何地方。
  - `viz`：`WgpuRenderer::sync_resources` 只拿 client 建的 shared image，拿掉從 frame 上傳像素的那段。
  - `renderer`：拿掉 `RendererEndpoints::gpu`、`ChildInit::gpu`。每個 compositor 都做 shared image，從自己的 process 來的等 region。
  - `browser`：每個 renderer process 一開始都給 16 塊 region（原本只給有 GPU 的）。`WebContents::new` 的 `gpu` 現在只用來告訴 renderer device 遺失了。
  - `shell`：
    - `headless.rs` 對每一種 launcher 都給 Viz 的 `GpuSharedImages`。
    - `BrowserView::new` 拿掉 `gpu` 參數：UI 一律做 shared image，一律登記 Viz 還緩衝區的通知（測試的 15 處呼叫跟著改）。
    - `BrowserView::ui_buffers_made_for_testing`：看 UI 的緩衝區建過幾塊（拿的是 `Weak`，不多一份擁有）。
- **測試**：
  - 改寫的：
    - `protocol`：`a_resources_pixels_are_those_of_its_size` 換成 `a_resource_is_at_most_a_textures_size`（寬、高各多 1 的不過，剛好 `MAX_TEXTURE_SIZE` 的過）。
    - `compositor`：讀 frame 像素的單元測試改從 `FakeGpu::pixels` 讀。
    - `viz`：
      - 帶像素的 resource 的測試改成先 `create_shared_image`。
      - `a_frame_wgpu_reports_an_error_of_isnt_copied_and_the_next_is_drawn` 原本用一張比 texture 寬的 frame 像素讓 wgpu 報錯，改成一張被 `destroy` 的 texture。
    - `browser`：`multi_local_root` 從 `CreateSharedImage` 的像素取色。
  - 新的：
    - `viz` 的 `a_shared_image_of_a_lost_device_isnt_drawn_till_made_again`。
    - `shell` 的 `browser_view::the_toolbar_draws_its_tiles_in_the_buffers_viz_gives_back`：重畫 8 次，緩衝區沒有多建。
- **mutation test**（`mutate-1c.toml`，6 個）：
  - 第一次跑抓到 4 個：resource 的寬、高不查，等於上限的不過，Viz 不畫 client 的 shared image。
  - 沒抓到的 2 個，補了測試之後用 `--only` 重跑，都抓到：
    - 「Viz 畫舊 device 的 shared image」：原本的 device 遺失測試只畫純色。補了上面的 `viz` 測試，wgpu 的驗證錯誤讓它 panic。
    - 「UI 的緩衝區不還回池子」：測試原本看緩衝區的位址。沒還的那塊在舊 tile 放掉時被釋放，allocator 把同一個位址給下一塊，看起來像重用。改成看池子建過幾塊：還回去時 0 塊，不還時 8 塊。
  - 沒有放進 mutation 的：headless 對 process 的 launcher 不給 GPU。headless 不處理 `about:gpucrash` 的 `LoseContext`，測試讓不了它的 device 遺失。記進 `docs/test-gaps.md` 的「只靠審查」。
- **文件**：
  - `docs/limitations.md`：拿掉「Viz 自己上傳的資源不重用」。
  - `docs/architecture.md`：Viz 的檢查改成只查 resource 的大小，frame 不帶像素。
- **其他測試**：
  - `cargo test -p protocol -p compositor -p viz -p renderer -p browser -p shell`：都通過（`browser` 263 + 398、`compositor` 211、`viz` 175、`shell` 1,070 + 125 + 14）。`hot_paths::` 沒有改預期，所以計數不變：process 的 renderer 本來就走 region。
  - `sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs 都通過。
  - 壓力測試（`test.py boundary`，`ci` profile）都通過，和 1b 的差不多：

    | 情境 | Browser 長了 | renderer |
    | --- | --- | --- |
    | `canvas-of-8192-every-frame` | 9 MiB | 1,393 MiB |
    | `canvases-every-frame` | 2 MiB | 1,673 MiB |
    | `compositor-heavy` | 37 MiB | 3,332 MiB |
    | `canvases-past-the-regions-every-frame` | 34 MiB | 340 MiB |

  - `python3 scripts/test.py browser fuzz`（Browser 收的 frame 的檢查改了）：2 個各 5 分鐘，沒有找到東西：`renderer_message` 25 萬次、`compromised_renderer` 7.0 萬次。
  - 量測工具的測試（renderer 的啟動參數改了）：
    - `blink_perf_test.py`、`census_test.py` 通過。
    - `raster_test.py` 的兩個、`speedometer_test.py` 的一個失敗，和 RFC 0205、0211 在 `main` 上記的同樣三個，和這份無關。
    - `raster_test` 的兩個都是到 `VizCompositorTh` 找 Browser 這一側的 span，但 Viz 和 GPU 的 thread 分開之後，那些工作在 `CrGpuMain` 上。in-process 的那一個這次停在 `Display::DrawAndSwap`，不是 0211 記的 `raster_threads`：compositor thread 這次沒有自己 raster tile，所以前面那一項過了。
    - `speedometer_test` 的探測頁還是預期 machopo 沒有 CSS nesting。
- **第一階段（1a、1b、1c）做完的檢查**：
  - `cargo test --workspace`：70 個 binary、7,867 個通過，2 個 ignored。
  - `cargo fmt --check`：這一段改到的 9 個檔案要排版，用 `rustfmt` 排了。
  - `cargo clippy --workspace --all-targets -- -D warnings`：通過。

### 2a：預算一個 process 一份（2026-12-17，Linux）

- **改的**：
  - `compositor`：
    - `LayerTreeHostImpl` 記自己的 tile 用了多少（`TileMemory`：看得到的、預先畫的）和同一個 process 別的 local root 用了多少。`assign_tile_memory` 拿兩個上限：看得到的 tile 對「預算 − 別的看得到的」，預先畫的連同自己看得到的對「預算 − 別的全部的」。排序本來就是看得到的在前，「一放不下，後面的都不放」照舊。
    - `CompositorRunner::run` 每一輪開頭把每個 local root 用的加起來，告訴每一個別的用了多少（`share_tile_memory`）。上限變得比自己用的少時設 `needs_prepaint`，idle 時排一次 chunk 讓出來；只在數字變了時設，不會讓 idle 空轉（chunk 只排放得下的，放不下的不算還有 prepaint）。
    - `LayerTreeHostImpl::set_visible`（`ProxyImpl::set_visible` 叫它）：藏起來時放掉 tile（和 `did_lose_layer_tree_frame_sink` 共用 `release_tile_resources`），上限是 0；切回來時 `tiles_prepared_for` 清掉，畫之前先排。
    - 別的 local root 讓出來的空間，要到這個 local root 下一次排 tile（捲動、commit）才用到，不另外叫它排：捲到的 tile 在畫之前照樣同步 raster。
  - `protocol`：`ChildProcessId`（Browser 自己的 UI 是 `BROWSER`，renderer 用 `RendererId` 的號碼）；`VizMsg::RegisterFrameSinkId` 帶上它。`SharedImageLimits`、`DEFAULT_TILE_MEMORY_LIMIT`、`SHARED_IMAGES_PER_CLIENT` 的說明改成照 process。
  - `viz`：`SharedImageUsage` 照 `ChildProcessId` 記，每張 shared image 記著它算在誰的帳上（`SharedImageCharge`），sink 走時一張張還；一個 process 沒有 image 時拿掉那一筆。shared image 只給登記過的 sink（root 也要登記：視窗的 root 是 Browser 的 UI，本來就登記；frame 照舊允許沒登記的 root 送）。
  - `browser`：登記主 frame、子 frame 的 sink 時帶上 renderer 的 process（`WebContents::frame_sink_process`、`RendererId::child_process_id`）。
  - `shell`：Browser 的 UI 登記成 `BROWSER`；headless 一開始就登記主 frame 的 sink（原本只當 root），之後換 renderer 時的主 frame sink 也登記。
- **測試**：
  - 新的：
    - `compositor`：`a_local_roots_visible_tiles_take_what_the_others_prepaint`（第二個的看得到的放進第一個預先畫的位置、第三個的看得到的一塊也拿不到、第一個被告知後讓出來）、`a_hidden_local_root_holds_no_tiles`（藏起來時 shared image 都還掉、commit 也不 raster、切回來先排）、`two_local_roots_share_the_tile_memory_visible_tiles_first` 和 `a_hidden_local_root_lets_its_tiles_go_till_shown`（真的 compositor thread）。
    - `viz`：`a_client_processs_sinks_share_its_limits`。
  - 加了檢查的：`browser` 的 `two_same_site_iframes_share_process`（Viz 聽到的 process：主 frame 是 A 的，兩個 iframe 都是 B 的）、`a_renderer_launched_again_has_a_frame_sink_of_its_own`（重開的 renderer 的 sink 是新的 process 的）；`shell` 的 `script::the_output_follows_the_tab_to_another_sites_renderer` 的頁面加一個點，tile 不是單色，要有 shared image。
  - 改寫的：建 shared image 的 `viz` 測試先登記 root（原本靠沒登記的 root 也拿得到，16 個失敗）；各測試登記 sink 的地方和收 `RegisterFrameSinkId` 的假 Viz 跟著改。
  - 壓力測試加 `canvases-in-frames-of-one-site-every-frame`：24 個別的網站的 iframe（同一個 renderer、24 個 local root），都在畫面上，各有一個每個畫面重畫的 512² 的 canvas。
    - iframe 的 interest rect 限在它自己的 viewport 裡，這一頁用的 tile 遠少於預算；要一個 process 的 tile 超過預算得疊上百個合成的 layer，帳的對錯由上面的單元測試守。
    - 第一版是 2048² 的 canvas、iframe 160×120 一行接一行排。machopo 通過，Chrome 沒有：一半的 iframe 在畫面外，Chrome 不跑畫面外的別的網站的 frame 的 animation frame，30 秒內等不到；它的 canvas 在 GPU process，24 張 2048² 是 384 MiB，Browser 加 GPU process 長了 406 MiB。改成 6×4 的格子（720×360）、512² 的 canvas：iframe 只有一塊 tile，canvas 多大和這個情境要測的無關。
- **mutation test**（`mutate-2a.toml`，20 個）：
  - 第一次跑抓到 18 個。
  - 沒抓到的 2 個，用 `--only` 重跑都抓到：
    - 「Viz 把 sink 的 image 算成它分頁的」：spec 的篩選字（`shared_image`）沒選到新的測試，改了 spec。
    - 「headless 不登記換上來的 renderer 的主 frame sink」：換網站的 headless 測試的頁面整片一個顏色，tile 不用 shared image。頁面加一個點。
  - 拿掉的 1 個：「沒登記的 root 也給 shared image」。正式的路上 root 都登記了，結果一樣。
- **文件**：
  - `docs/architecture.md`：GPU 的記憶體那一條改成一個 process 一份、看得到的跨 local root 先拿、藏起來的放掉、Viz 照 process 擋；「和 Chromium 刻意不同的地方」加一列 tile 的記憶體。
  - `docs/limitations.md`：shared image 的上限是每個 client process 的。
- **其他測試**：
  - `cargo test -p protocol -p compositor -p viz -p browser -p shell`：都通過（`browser` 263 + 398、`compositor` 215、`viz` 177、`shell` 1,071 + 125 + 14）。
  - `sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs 都通過。
  - `cargo fmt --check`：改到的檔案用 `rustfmt` 排過。
  - 壓力測試（`test.py boundary`，`ci` profile）都通過：

    | 情境 | Browser 長了 | renderer |
    | --- | --- | --- |
    | `canvas-of-8192-every-frame` | 10 MiB | 1,394 MiB |
    | `canvases-every-frame` | 4 MiB | 1,674 MiB |
    | `canvases-in-frames-of-one-site-every-frame`（新的） | 6 MiB | 317 MiB |
    | `canvases-past-the-regions-every-frame` | 28 MiB | 339 MiB |
    | `compositor-heavy` | 36 MiB | 3,379 MiB |
    | `frame-churn` | 13 MiB | 235 MiB |
    | `frame-churn-quiet` | 3 MiB | 232 MiB |

    新的情境在 Chrome（`--browser chrome`，152.0.7977.82）也通過：Browser 加 GPU process 長了 95 MiB、renderer 282 MiB。
  - `cargo clippy -p protocol -p compositor -p viz -p browser -p shell --all-targets -- -D warnings`：通過。
  - 沒有跑的：`test.py browser fuzz`（Browser 檢查 renderer 訊息的地方沒有改：`RegisterFrameSinkId` 是 Browser 送給 Viz 的）、量測工具的測試（renderer 的啟動沒有改）。
  - 切回藏起來的分頁時重新 raster 要多久（「已決定的事項」第 8 條）：留到 2d 量。

### 2b：Viz 拒絕（2026-12-17，Linux）

- **改的**：
  - `viz`：
    - `validate_shared_image` 分出拒絕的原因（`NotMade`）。說不通的（沒登記的 sink、大小和像素不合、同一個編號建兩次）照舊只丟掉；超過 process 的張數或位元組是壞訊息（`error!`）；合計滿了是 context lost（`warn!`）。
    - GPU 配不出記憶體（wgpu 的 `OutOfMemory`，`wgpu_renderer::failure_of`）也是 context lost。沒有 GPU、驗證和內部錯誤不是：device 遺失本來就告訴每個 renderer。`DirectRenderer::create_shared_image` 回 `Result<_, SharedImageFailure>`。
    - `SharedImageUsage` 記每個 process 被告訴過什麼（`Told`）：
      - 壞訊息只說一次，留到它的 sink 都走了。
      - context lost 說一次，到它 `DestroySharedImage` 之後在 Viz 一張都沒有了才清掉。刪的不一定是 Viz 知道的：一張都沒有時被拒絕的 process，它的 compositor 照樣刪被拒絕的 tile 的 mailbox。
      - Viz 自己因為 GPU 失敗拿掉的 image 不算回答。
    - `Display::create_shared_image` 和 `shared_image_failed` 回 `TellClient`，Viz thread 經過那個 sink 的 `BeginFrameObserver` 告訴 client。
  - `protocol`：`BeginFrameObserver` 加 `with_context_lost`、`with_bad_message`。`TILE_IMAGES_PER_PROCESS` 是 `SHARED_IMAGES_PER_CLIENT` 的一半，編譯期檢查。
  - `browser`：
    - `BadMessageReason::SharedImagesPastLimit`（`SenderChecked`）。
    - `WebContents` 給 sink 的 observer 接上兩條：context lost 送給那個 renderer process 的 compositor（`CompositorMsg::ContextLost`，整個 process）；壞訊息和 IO thread 查到的走同一條路（`ContentsEvent::BadMessage`）。
  - `compositor`：
    - tile 的帳加上張數（`Held`：位元組和張數），有像素的 tile 算一張。`LayerTreeSettings::tile_image_limit` 預設是 `TILE_IMAGES_PER_PROCESS`。
    - 找到的 bug（一）：`CompositorRunner` 一輪裡幾個 local root 的 deadline 同時到時，只在一輪開頭說過一次別的用了多少，每一個都照同一份數字 raster。兩處 deadline 的迴圈改成 `fire_commit_deadlines`，每個 local root 畫之前先 `share_tile_memory`。
    - 找到的 bug（二）：mutation test 找到的（下面）。整個 process 的 context lost 在一個 task 裡交給每個 local root，在等 main frame 的那幾個在 `did_lose_layer_tree_frame_sink` 裡馬上畫、raster，中間沒有人告訴它們別的拿了多少，用的還是 context lost 之前的數字。改成把 deadline 提前到現在（cc 的 `Scheduler::DidLoseLayerTreeFrameSink` 也是：frame sink 沒了，`ShouldAbortCurrentFrame`，deadline 變成 `IMMEDIATE`，另一個 task），下一輪由 `fire_commit_deadlines` 一個一個畫，每個 local root 都已經放掉 tile。`ProxyImpl` 的 `commit_deadline_preempted_by_scroll_hide_and_context_lost` 本來寫的是「deadline 的期間 context lost 要馬上畫」，改成「deadline 提前、到 deadline 才畫」。
  - `shell`：headless 收 `CreateSharedImage` 的那段拉成 `create_shared_image`，一樣告訴 client。
  - Browser 自己的 UI 不接：`BrowserView::new` 的 14 個呼叫的地方都要改，被拒絕的那幾張 tile 不畫。記進 `docs/limitations.md`。
- **測試**：
  - `viz`：
    - `a_client_process_past_its_limits_is_told_a_bad_message_once`
    - `with_no_memory_a_client_process_loses_its_context_till_its_images_go`
    - `the_thread_tells_a_client_of_an_image_not_made`：假的 renderer 的第一張回 OutOfMemory。
    - `a_failure_for_an_image_made_again_is_the_old_ones`：GPU 沒建出來的是舊的那一張時，新的留著、不說。
    - `wgpus_errors_are_handled_by_their_kind` 加上錯誤對到哪一種失敗。
  - `compositor`：
    - `tiles_with_pixels_are_no_more_than_the_image_limit`
    - `local_roots_drawn_at_one_deadline_share_the_tile_memory`：三個 local root 都在等 main frame 時 context lost，deadline 一起到，各要 8 張的空間，預算 16 張，畫的是 `[0, 8, 8]`（每個畫之前不說的話是 `[8, 8, 8]`）。
  - `browser`：`viz_tells_the_renderer_process_of_images_not_made`（同一個 process、自己的 process 兩種）。兩個分頁共用一個 renderer；從第一個分頁的 sink 說 context lost，兩個的 shared image 都換新的；從第二個的 sink 說壞訊息，兩個分頁都 crashed。
  - `shell`：`headless_tells_a_client_of_a_shared_image_not_made`。
- **mutation test**（`mutate-2b.toml`，30 個）：
  - 第一次跑抓到 27 個。沒抓到的 3 個：
    - 「deadline 一起到時只在開頭說一次別的用了多少」：新的 `compositor` 測試先 context lost 再送 `BeginFrame`，context lost 之後 `needs_redraw`，`BeginFrame` 一到就畫，每個在自己的 task 裡，根本沒走到 deadline。查這件事時找到上面的 bug（二）。測試改成三個都在等 main frame 時 context lost，加一個 mutant「context lost 時在等 deadline 的馬上畫」（`ProxyImpl` 改過的測試抓到）。
    - 「GPU 沒建出來的 image，client 刪掉又用同一個編號建了，還是把新的拿掉」：這個檢查 2b 之前就有（`remove_shared_image_if`），一直沒有測試。加 `viz` 的 `a_failure_for_an_image_made_again_is_the_old_ones`。
    - 「上傳的錯誤不管哪一種都當成沒有 GPU」：只有 wgpu 真的回報記憶體不夠時看得出差別，測試造不出來（驗證錯誤兩邊都是沒有 GPU）。從 spec 拿掉，記在 `docs/test-gaps.md` 的那一列。
  - 用 `--only` 重跑那兩個和新的一個：3 個都抓到。
- **文件**：
  - `docs/architecture.md`：
    - 「Process 的邊界」第 6 條：超過 process 的上限的例外。
    - 第 8 條：張數、同時到的 deadline、壞訊息和 context lost。
    - 「和 Chromium 刻意不同的地方」的 tile 的記憶體一列，和 `viz` 的那一列。
  - `docs/limitations.md`：
    - 合計一直是滿的時，每次重畫都再被拒絕。
    - Browser 的 UI 不被告訴。
    - GPU 配不出記憶體時告訴 renderer。
  - `docs/test-gaps.md`：wgpu 真的回報記憶體不夠時的那一列，加上現在怎麼守。
- **其他測試**：
  - `cargo test -p protocol -p compositor -p viz -p browser -p shell -p renderer`：都通過（`browser` 263 + 400、`compositor` 217、`protocol` 88 + 20、`renderer` 299、`viz` 181 + 6、`shell` 1,071 + 126 + 14）。
  - `sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs 都通過。boundary 第一次沒過兩處：
    - `BeginFrameObserver` 新的兩個 callback 加進 `PROTOCOL_ALLOWED`（Browser 和 Viz 之間）。
    - `context_lost_sender` 的送出結果改用 `log_unsent`，不加 `let_underscore_must_use` 的舊債。
  - `cargo fmt --check`、`cargo clippy -p protocol -p compositor -p viz -p browser -p shell -p renderer --all-targets -- -D warnings`：通過。
  - `test.py browser fuzz`（各 5 分鐘）：`renderer_message` 251,394 次、`compromised_renderer` 73,916 次，沒有失敗。
  - 壓力測試（`test.py boundary`，整套 74 個，`ci` profile）：0 個不如預期，沒有 renderer 因為 `SharedImagesPastLimit` 被結束、也沒有 context lost。和這一步有關的：

    | 情境 | Browser 長了 | renderer |
    | --- | --- | --- |
    | `canvas-of-8192-every-frame` | 8 MiB | 1,393 MiB |
    | `canvases-every-frame` | 3 MiB | 1,674 MiB |
    | `canvases-in-frames-of-one-site-every-frame` | 9 MiB | 315 MiB |
    | `canvases-past-the-regions-every-frame` | 32 MiB | 336 MiB |
    | `compositor-heavy` | 33 MiB | 3,351 MiB |
    | `frame-churn` | 18 MiB | 236 MiB |
    | `frame-churn-quiet` | 4 MiB | 231 MiB |

  - 沒有跑的：量測工具的測試（renderer 的啟動沒有改）。

### 2c：`CompositorFrame` 的上限（2026-12-17，Linux）

- **改的**：
  - `protocol`：
    - `MAX_RESOURCES`（65,536，`SHARED_IMAGES_PER_CLIENT`），`check` 多一條 `TooManyResources`；`TILE_IMAGES_PER_PROCESS <= MAX_RESOURCES` 編譯期檢查。
    - `CompositorFrame`、`CompositorRenderPass`、`CompositorFrameMetadata`、`HitTestRegionList` 改成手寫的 `MaxWireLen`，欄位照舊是 `Vec`：
      - quad 和 shared quad state 不論在哪個 pass 一起算（`MAX_QUADS`、`MAX_QUADS + 1`）。
      - 每個 pass 除了 quad 以外的部分照 `MAX_RENDER_PASSES` 算，兩個清單的長度照一個 frame 的 quad 最多能讓它多長算，filter 兩組各 `MAX_FILTERS`。
      - 一個 pass 單獨的上限是它拿著整個 frame 的 quad。
    - `CompositorFrame` 的上限是 92,869,148 bytes（88.6 MiB），一則訊息最多 134,217,711。`SubmitCompositorFrame` 標成 `size=bounded(89MiB)`，`MESSAGES.md` 重新產生。
    - `viz.rs` 的 12 處 `legacy_unbounded` 都拿掉（RFC 寫的 14 處，1b、1c 已經少了兩處），`sanity.py` 的 `PROTOCOL_LEGACY_UNBOUNDED` 拿掉 `viz.rs` 那一行，四個 impl 登記在 `PROTOCOL_MANUAL_MAX_WIRE_LEN`。
  - 送的一方不另外查 resource 的個數：一個 frame 一塊有像素的 tile 一個 resource，不超過 `tile_image_limit`（只有預設值 `TILE_IMAGES_PER_PROCESS` 和一個測試會設它）。寫在 `LayerTreeSettings::tile_image_limit` 和 `BadMessageReason::FrameSink` 的說明裡。
- **測試**：
  - `a_frame_at_every_limit_is_as_long_as_its_bound`：每個元素最長（先查每一種的編碼正好是它的 `MAX_WIRE_LEN`），每個清單到上限，metadata、hit test 的清單、單獨一個 pass 的編碼正好等於手寫的上限。frame 的除了 root 以外的 pass 沒有 quad，兩個長度各少 2 bytes，加回去也正好相等。struct literal 寫出每個欄位，新的欄位沒算進去就編譯不過。跑 0.23 秒（frame 編碼約 93 MB）。
  - `a_frame_has_so_many_passes_resources_quads_and_states_at_most`（原本的 `..._passes_quads_and_states_at_most`）加 resource：65,536 個可以，65,537 個是 `TooManyResources`。
- **mutation test**（`mutate-2c.toml`，15 個）：都抓到。手寫上限的每一項各拿掉或改小一個，和 `check` 的 resource 上限。
- **文件**：
  - `docs/architecture.md`：「Process 的邊界」第 6 條加 resource 的上限，和這幾個個數就是 frame 的線材長度上限。
  - `crates/protocol/README.md`：手寫 `impl MaxWireLen` 的適用情況改成「每個畫面都送、上限由收的一方的檢查定」，說明 `CompositorFrame` 怎麼算、測試怎麼驗。`bounded.rs` 開頭的說明跟著改。
- **其他測試**：
  - `cargo test -p protocol -p compositor -p viz -p browser -p shell -p renderer`：`browser` 263 + 400、`compositor` 217、`protocol` 89 + 20、`renderer` 299、`viz` 181、`shell` 126 + 14 都通過。
  - `shell` 的整合測試 1,071 個失敗 1 個：`clear_site_data::clear_site_data_wildcard_clears_all_storage_and_live_renderer_caches_multi_process`，第二次開同一個 profile 的資料夾時 `InUse`，占用的是測試自己的 process。和 `docs/test-gaps.md` 記著的 `dom_storage`、`blob_registry` 那兩個是同一個原因（關閉時不等拿著 profile 的背景 thread），這一步沒有動到。單獨跑 5 次都通過，記進那一列。
  - `sanity.py` 的 boundary、numerics、docs 和 `sanity_boundary_test.py` 都通過；`protocol_overview.py --check` 在重新產生 `MESSAGES.md` 之後通過。
  - `cargo fmt --check`、`cargo clippy -p protocol -p compositor -p viz -p browser -p shell -p renderer --all-targets -- -D warnings`：通過。

### 2d：量和驗收、收尾（2026-12-17，Linux）

- **量測**：照第 11 條，結果在上面的「效率（目標 7）」和「切回分頁」。
  - `bench.py ipc --against 34f7378a`：`../machopo-against` 從 `546e6954` 切到 `34f7378a`、build 進 `target/against`。
  - 切回分頁：兩個版本都是 `perf`（現在的是 `f9b254b2`），每次切回去都畫出新的 frame，沒有一次等不到。`34f7378a` 切回去時分頁的 compositor 一塊 tile 都沒有 raster，現在每次 raster 的塊數都一樣（34、65、102）：看得到的全部重來，沒有留下的。
- **Speedometer**（使用者要求的，`python3 scripts/bench.py speedometer --against 34f7378a`，輪流各 3 次、每次 10 個 iteration；machopo `perf`，renderer 是自己的 process）：沒有變慢。
  - 20 個 suite 的幾何平均 +0.9%，每個 suite 的 95% 區間都重疊；記憶體峰值 −1.8% 到 +2.5%。
  - 變最多的兩個再量（`--suites ... --runs 5`）：TodoMVC-JavaScript-ES5 第一次 +5.6%，再量 +0.2%（25.6 對 25.7 ms）；Charts-observable-plot 兩次都是 +3%（36.8 對 38.0、36.5 對 37.7 ms）。
  - Charts-observable-plot 再查：
    - `--sample --against`（renderer 的 main thread，計時的區間）：指令數 +1.7%，多的大部分是 V8 的 GC（scavenge，落在計時區間裡的量每次 run 不同：現在的 29–118 個樣本，`34f7378a` 的 19–22 個）；去掉 GC 是 +0.5%，兩邊的範圍重疊。多出的函式裡沒有這份改過的程式（canvas、paint、compositing），它是 SVG 的圖表。
    - 用工具的 `time_suites` 輪流各跑 5 次、分開每個 test 的 sync 和 async（一次性的腳本）：總時間 37.15 對 36.95 ms（−0.5%），每個 test 的 sync、async 都差不到 0.1 ms。前兩次的 +3% 沒有重現。

  | Suite | 第 0 段 | 現在 | 變化 |
  | --- | --- | --- | --- |
  | 幾何平均（20 個） | | | +0.9% |
  | TodoMVC-JavaScript-ES5（再量，5 次） | 25.6（25.3–26.7） | 25.7（25.4–26.6） | +0.2% |
  | Charts-observable-plot（再量，5 次） | 36.5（35.7–38.2） | 37.7（36.8–38.3） | +3.1% |
  | Charts-observable-plot（sync 和 async 分開，5 次） | 37.15 | 36.95 | −0.5% |
- **真視窗的情境**（2b 改了 Viz 的 `WgpuRenderer`，藏起來的分頁放掉 tile）：`python3 scripts/test.py scenarios --window canvas offscreen-canvas tabs tab-strip link-tabs`，6 個都通過，看了 canvas 和 `OffscreenCanvas` 的截圖。
- **壓力測試**（`test.py boundary`，最後的版本）：這份的四個都是預期的通過：

  | 情境 | Browser 長了 | renderer |
  | --- | --- | --- |
  | `canvas-of-8192-every-frame` | 8 MiB | 1,393 MiB |
  | `canvases-every-frame` | 3 MiB | 1,674 MiB |
  | `canvases-in-frames-of-one-site-every-frame` | 8 MiB | 314 MiB |
  | `canvases-past-the-regions-every-frame` | 30 MiB | 339 MiB |
- **mutation test 的 spec**：每一步的結果都記在上面，`mutate-*.toml` 七個刪掉（在 git 的歷史裡）。

### 每個階段結束的檢查

- **第 1 階段**：在 1c 那一段。
- **第 2 階段**（`f9b254b2`）：
  - `cargo test --workspace`：70 個測試 binary，7,882 個通過，2 個照設計跳過；
  - `cargo fmt --check`；
  - `cargo clippy --workspace --all-targets -- -D warnings`；
  - `sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs。

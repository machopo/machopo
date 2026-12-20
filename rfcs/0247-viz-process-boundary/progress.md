# RFC 0247 的進度：Viz 的邊界能過 process

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-19
- 完成日期：2026-12-20
- 驗證平台：Linux（Fedora 45，x86_64，Ryzen AI 9 HX 370，24 核、62 GiB，AMD Radeon 890M，Wayland），Rust 1.99.0；macOS 和 Windows 沒有跑（`child_process_launcher` 在 Windows 上才走到的那一段沒有驗證）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. Viz 往外的訊息和 host | ✅ | 2026-12-20 |
| 2. 剩下的 closure 和共用的東西 | ✅ | 2026-12-20 |
| 3. child 的種類和 launcher | ✅ | 2026-12-20 |

## 驗收

照 `README.md` 的「動機」的六個目標。mutation test 的結果在下面「做過的檢查」；spec 已刪，要看的話在 git 的歷史裡。

### 訊息是值（目標 1）

| 項目 | 怎麼驗證 |
| --- | --- |
| Viz 往外說的兩種訊息（給 client 的、給 Browser 的）和啟動時的 `VizInit` 能序列化，每個 variant 編了再解回來一樣 | `cargo test -p protocol --test it boundary::`（`what_viz_tells_the_client_and_the_browser_round_trips`、`what_viz_starts_with_round_trips`） |
| `protocol::viz` 不剩 callback 和 `Vec<u8>`，只有 client 的端點一項例外 | `python3 scripts/sanity.py boundary`、`python3 scripts/sanity_boundary_test.py` |

### Viz 那一側（目標 1、3）

| 項目 | 怎麼驗證 |
| --- | --- |
| `Display` 判斷第一次 activation：每個 sink 一次、每個 frame 的 token 都說，作廢之後再登記時再說一次 | `cargo test -p viz --lib display::tests::the_browser_hears_a_sinks_first_frame_once_and_each_token` |
| Viz 的 thread：給 client 的經過登記時給的端點（`BeginFrame`、像素還回來、context lost、做不出來的 image），給 Browser 的經過啟動時給的路（activation、hit test 先更新再說 token、壞訊息、截圖的結果、畫不了） | `cargo test -p viz --lib thread::` |
| device 換了新的時每個 sink 聽到一次 context lost，記憶體不夠時那個 process 的每個 sink 聽到一次、別的 process 的沒有 | `cargo test -p viz --lib thread::a_new_device_is_every_clients_context_lost`、`thread::the_thread_tells_a_client_of_an_image_not_made` |
| Viz 用 `VizInit` 的 root 和 shared image 的上限 | `cargo test -p viz --lib thread::` |

### Browser 這一側（目標 2、3）

| 項目 | 怎麼驗證 |
| --- | --- |
| 給 Browser 的照 sink 的號碼到分頁，Browser 自己的沒有人收，hit test 給 embedder，其他的給 `GpuHost` | `cargo test -p browser --lib web_contents::tests::what_viz_tells_the_browser_goes_to_the_tab_whose_sink_it_names` |
| sink 的壞訊息結束用那個 sink 的 renderer（現在的或 speculative 的 local root），不是分頁的 sink 的不結束任何 renderer | `cargo test -p browser --lib web_contents::tests::a_frame_sinks_bad_message_ends_its_renderer` |
| renderer 的端點：`BeginFrame`、context lost、像素還回來都給自己那個 local root | `cargo test -p browser --test it multi_local_root::`、`cargo test -p shell --test it hot_paths::ten_frames`、`compositor` 的 `proxy_main::` |
| 截圖是回答的訊息：Browser 編的號碼、`BigBuffer` 的像素；只回給要的那一個、只回一次，長度不對的是「沒有結果」，不認得的號碼丟掉，Viz 不在了時等著的拿到「沒有結果」 | `cargo test -p browser --lib gpu_host::`、`cargo test -p shell --test it windowless::a_copy_waiting_at_shutdown_gets_none` |
| Viz 畫不了時 machopo 結束；`SystemInfo.getInfo` 的 GPU 是 Viz 最後說的 | `cargo test -p browser --lib gpu_host::the_gpu_is_as_viz_last_said`、`cargo test -p shell --test it windowless::viz_that_cant_draw_ends_the_run` |
| Browser 自己的 UI 走同一條路：工具列的 `BeginFrame`、像素回到池子、context lost 時重新畫；headless 照樣告訴自己的 client | `cargo test -p shell --test it browser_view::`（`the_toolbar_is_drawn_again_when_the_gpu_is_lost`）、`cargo test -p shell --lib headless::` |

### child 的種類和 launcher（目標 4、5）

| 項目 | 怎麼驗證 |
| --- | --- |
| `GpuHost` 照 launcher 啟動 Viz、收尾和丟掉時等 Viz 結束，等著的截圖拿到「沒有結果」 | `cargo test -p browser --lib gpu_host::`、`cargo test -p shell --test it windowless::viz_has_ended_once_the_browser_is_shut_down` |
| `main` 照 `--type=` 在一處分派，不認得的種類以 2 結束；renderer 照舊 | `cargo test -p shell --test it renderer_process::` |
| 量測工具照舊（renderer 的啟動改了） | `scripts/bench/` 底下的 `speedometer/speedometer_test.py`、`blink_perf/blink_perf_test.py`、`raster/raster_test.py`、`census/census_test.py`、`ipc/ipc_test.py`（`main` 上本來就失敗的三個，下面「跑過的」） |

### 行為不變（目標 6）

| 項目 | 怎麼驗證 |
| --- | --- |
| 視窗、沒有平台視窗、headless、`--single-process` | `cargo test --workspace`、`python3 scripts/test.py scenarios`、`python3 scripts/test.py scenarios --window`（包括 `gpu-crash`：`about:gpucrash` 之後分頁列、工具列和網頁都重新畫出來） |

## 做過的檢查

### mutation test

三段各一份 spec，一共 70 條；跑完檔案都還原了（每次跑完每條的 `from` 都還在原處各一次，`target/mutate/originals/` 是空的）。

| 段 | 條數 | 第一次抓到 | 沒抓到的和補上的 |
| --- | --- | --- | --- |
| 1（Viz 往外的訊息） | 26 | 24 | 「renderer 的端點丟掉像素還回來」第一次指的測試錯了（`browser` 的 `navigation::` 的假 Viz 自己經過分頁的端點還像素），改用數那則訊息的 `shell` 的 `hot_paths::ten_frames`，抓到。1 條等價，見下面 |
| 2（截圖、device 遺失、畫不了、GPU 的資訊） | 32 | 30 | 2 條 hung（跑到 900 秒的期限）：視窗看到畫不了不回 `Err`、`windowless::drive` 看到 `Err` 照樣繼續。`viz_that_cant_draw_ends_the_run` 送完失敗之後通道還開著，`drive` 沒有別的理由停；改成送完就放掉送的一端，兩條都變成失敗 |
| 3（launcher 和 `--type=`） | 12 | 11 | 1 條 hung（600 秒，算抓到）：host 不送 `Shutdown`。它接著等 Viz 的 thread，Viz 的通道還有 Browser 拿著的送的一端，不會自己結束；`BrowserWindow` 不能交給別的 thread，測試沒辦法在期限內先失敗 |

- 等價的一條：headless 從回傳裡找 root 的 token 時拿第一個而不是最後一個。`SurfaceAggregator::activate_queue` 一次呼叫裡每個 sink 最多 activation 一次（一開始的那一個先清掉自己的 pending，之後排進來的是 `take()` 出來的 pending），一份回傳裡 root 的 `FrameTokenChanged` 最多一則。
- 沒排的：`child_process_launcher::launch` 是搬過去的程式，`started` 和交出的檔案只在 Windows 上用，這台機器上沒有測試會走到；`main` 的 renderer 和 probe 那兩支是原本的兩個 `if`，`renderer_process::` 照舊走到。
- 收尾時加跑一條：`BrowserWindow` 的 `Drop` 不 shutdown（沒有 `shutdown` 就丟掉的視窗）。沒抓到，和第 3 段之前一樣；它原本守的「Viz 還在建 device、process 就結束」改由 `GpuHost` 丟掉時等 Viz 守著（`gpu_host::a_host_dropped_waits_for_its_viz_to_end`，每次都重現），剩下的「renderer 結束之後才關 profile」沒有測試看，`docs/test-gaps.md` 的那一條跟著改寫，`Drop` 的註解也是。
- 只靠審查的（`docs/test-gaps.md`）：視窗把 `UiFrameSinkEvent` 轉成 `ShellEvent`、`Err` 時收尾；同一個 process 裡 Browser 和 Viz 之間的訊息不編碼；沒有 `shutdown` 就丟掉的 `BrowserWindow` 的 renderer 和 profile 的收尾。

### 量測

不排效能量測（`README.md` 的「測試」）。下面兩個是決定設計時量的，都是單獨的 Rust 程式，不是 machopo 裡的量測；Linux，24 核。

#### 表加一把鎖的成本（第 1 階段開始前，2026-12-19）

決定 host 的形狀時量的（`README.md` 的已決定的事項第 6 條），`rustc -O`，跑三次：

| 情況 | 每次 |
| --- | --- |
| 只查表（32 筆的 `HashMap`），不鎖 | 4.5 到 5.1 ns |
| `std::sync::RwLock` 讀鎖加查表，一條 thread | 11.7 到 16.8 ns |
| 兩條 thread 不停地同時讀 | 37.8 到 38.2 ns |
| 同上，加上每 1 ms 寫一次 | 39.1 到 41.9 ns |
| 參考：`bench.py ipc` 的 `websocket-small-messages`（一則小訊息到自己一個 process 的 renderer，2026-12-19 的 `compare.md`） | 2.7 µs |

鎖每則多 7 到 35 ns。最後選的做法沒有這把鎖，不選它的理由是擁有方式，不是這個成本。

#### 截圖的編碼要多久（第 2 階段開始前，2026-12-20）

決定截圖的 callback 在哪條 thread 上跑時量的（`README.md` 的已決定的事項第 9 條）：和 machopo 同版本的 `png`（0.18.1）、`base64`（0.22.1），照 `shell::headless::encode_png` 和 `automation_session.rs` 的 `copy_page`、`copy_output` 做；dev 照 machopo 的設定（自己的程式 opt-level 1、依賴 2）。圖是真視窗情境的兩張截圖（網頁的畫面），各跑 7 次：

| | 800×600 | 1365×1024 |
| --- | --- | --- |
| `Page.captureScreenshot`（裁切、PNG、base64），dev | 6.4 到 9.9 ms（中位數 6.5） | 25.9 到 28.2 ms（中位數 26.1） |
| 同上，release | 4.0 到 9.3 ms（中位數 8.7） | 18.1 到 19.2 ms（中位數 18.3） |
| `Machopo.captureWindow`（原始像素的 base64），中位數 | 0.8 ms（dev）、1.7 ms（release） | 3.4 ms（dev）、2.8 ms（release） |

情境的 `wait-change` 約每 16 ms 截一次再等下一個 frame（`automation.rs` 的 `POLL`），約 33 ms 一次，`captureWindow` 放在 UI thread 上時約佔它一成。

### 行為的改變

- 工具列的 shared image 因為記憶體不夠被拒絕時，也聽到 context lost、重新 raster（原本沒有人告訴它，`docs/limitations.md` 的那一句拿掉）。
- 視窗一開始就建不起 renderer 時，原本 Viz 的 thread 結束、視窗留著不畫；現在和 device 重建不了一樣，machopo 收尾、以結束碼 1 結束。沒有平台視窗的原本靠通道斷了結束，現在是 `Ended::GpuFailed`。
- 一個 process 的記憶體不夠時，原本 renderer 的端點送「沒有 local root」的 `ContextLost`、由 compositor 給每個 local root；現在 Viz 告訴那個 process 的每個 sink，各自送給自己的 local root，結果一樣（每個 local root 聽到一次）。
- `machopo --type=<不認得的種類>` 原本當成 Browser 的參數，說 `unknown option "--type"` 和用法；現在說那不是 machopo 啟動的種類，結束碼一樣是 2。

### 找到的問題

- 第 1 段的設計改了兩處（都寫回 `README.md`）：sink 不另外放表（已決定的事項第 8 條）；`Display` 原本只說登記了的 sink 的 activation，視窗的 root 不登記，root 單獨 activation 時 hit test 要等到下一輪才更新，改成每個 activation 都說、不是分頁的 sink 由 Browser 不理（`client_id` 0 的在 `viz_host_event` 就丟掉，不叫醒 UI thread）。
- `browser` 的 `navigation::the_renderer_going_is_the_last_message`：測試的分頁和假 Viz 各拿著一個給 Browser 的 `Sender`，分頁關掉之後通道一直不斷。改成測試拿 `Weak`，強的那一個由分頁的 callback 拿著（`WebContents::shut_down` 時放掉），和 embedder 一樣。
- `scroll-experience` 情境在真視窗裡每次都失敗（`main` 上就有）：它在 x=795 找右邊緣的捲軸，卻沒寫 `window size=800x600`，真視窗是這台視窗自己的預設大小（1365 寬）。補上那一行。
- 第 3 段：`viz` 的兩個 spawn 的 `BeginFrameSource` 參數每個呼叫的地方給的都是 `BeginFrameSource::new()`，拿掉、改在 Viz 的 thread 裡建；`BrowserWindow::start` 不再是泛型，`too_many_arguments` 的 allow 跟著拿掉。
- clippy 抓到的四個：`viz` 測試裡太複雜的型別改用 `FrameSinkManagerClient`；`shell` 的 `workers.rs` 的假 Viz 的參數太多，收成一個 struct；`windowless.rs` 測試裡 `browser()` 的回傳型別收成一個 `type`；`gpu_host` 的測試裡 `drop` 一個 `Copy` 的值（`dropping_copy_types`，rebase 之後跑時才抓到）。

### 不穩定的測試

- `shell` 的 `lazy_images::which_lazy_images_load`：第 1、3 段各失敗一次（`assert_no_dom_task_lost`），`docs/test-gaps.md` 已經記著，`main` 上也會；重跑都過。
- `browser` 的 `shared_worker::tests::shared_worker_rejects_mismatched_secure_context_and_propagates_flag`：rebase 之後整套跑時失敗一次，單獨跑 8 次都過。原因：測試自己交 `w.js`、`w2.js` 的回應，`net` 照樣真的去抓，DNS 失敗之後的 `SharedWorkerScriptFetched` 放進同一條事件佇列，機器忙時它比測試後面等的 `blob:` worker 的事件先到。和這份無關（這份對 `shared_worker.rs` 只拿掉了一個參數），記進 `docs/test-gaps.md`。

### 跑過的（最後一次，2026-12-20）

- `cargo test --workspace --no-fail-fast`：71 個 binary，8567 個過、0 個失敗、2 個 ignored（第 1 段結束時 8555 個，第 2 段 8562 個）。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 過。
- `sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs；`python3 scripts/sanity_boundary_test.py`；`python3 scripts/protocol_overview.py --check`：過。
- `python3 scripts/test.py scenarios`：152 次，0 個失敗。
- `python3 scripts/test.py scenarios --window`：115 次，0 個失敗；pipe 和平台層的測試過。看過 `gpu-crash` 的 `recovered.png`（`about:gpucrash` 之後分頁列、工具列和網頁都重新畫出來）和 `scroll-experience` 的 `scrollbar-hovered.png`。
- 量測工具的測試（第 3 段改了 renderer 的啟動）：`blink_perf_test.py`、`census_test.py`、`ipc_test.py` 過。`raster_test.py` 的兩個失敗，是 RFC 0205、0211、0222、0231 在 `main` 上記的同樣兩個（到 `VizCompositorTh` 找 Browser 這一側的 span，那些工作在 `CrGpuMain` 上）。`speedometer_test.py` 整套跑兩次各失敗 1 個，看了名字的那一次是 `test_the_windows_are_the_runners_times`（trace 裡 runner 的標記之間比 runner 回報的多 0.194 ms，容許 0.15 ms），它單獨跑 6 次都過；RFC 0125 在 `main` 上記過同一個、差 0.19 到 0.20 ms。這份沒有動到 trace 的標記和 runner。
- merge 之前 rebase 到 `main`（它多了 RFC 0243、0246、0248、0249 的 11 個 commit；只有 `rfcs/README.md` 的索引衝突）之後再跑：`cargo fmt --check`、clippy、`sanity.py` 的七項、`protocol_overview.py --check` 過；`cargo test --workspace --no-fail-fast` 71 個 binary，8653 個過、1 個失敗（上面 `shared_worker` 的那一個）、2 個 ignored。`viz` 的 `thread.rs` 還有幾處註解寫著拿掉了的 `on_first_frame`、`on_frame_token`，改成訊息的名字。
- `reftest`、`wdspec`、`matrix`、`fuzz` 沒有在本機跑（每天的 CI 跑）；WPT 沒有跑（沒有動到網頁平台的行為）。

# RFC 0247 的進度：Viz 的邊界能過 process

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 Viz 往外的訊息和 host | ✅ | 2026-12-20 |
| 2 剩下的 closure 和共用的東西 | ✅ | 2026-12-20 |
| 3 child 的種類和 launcher | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| Viz 往外說的兩種訊息（給 client 的、給 Browser 的）能序列化，每個 variant 編了再解回來一樣 | `cargo test -p protocol --test it boundary::what_viz_tells_the_client_and_the_browser_round_trips`、`python3 scripts/sanity.py boundary`（`protocol::viz` 只剩 client 的端點一項例外） |
| `Display` 判斷第一次 activation：每個 sink 一次、每個 frame 的 token 都說，作廢之後再登記時再說一次 | `cargo test -p viz --lib display::tests::the_browser_hears_a_sinks_first_frame_once_and_each_token` |
| Viz 的 thread：給 client 的經過登記時給的端點（`BeginFrame`、像素還回來、context lost、做不出來的 image），給 Browser 的經過 host（activation、hit test 先更新再說 token、壞訊息） | `cargo test -p viz --lib thread::` |
| 給 Browser 的照 sink 的號碼到分頁，Browser 自己的沒有人收，hit test 給 embedder | `cargo test -p browser --lib web_contents::tests::what_viz_tells_the_browser_goes_to_the_tab_whose_sink_it_names` |
| sink 的壞訊息結束用那個 sink 的 renderer（現在的或 speculative 的 local root），不是分頁的 sink 的不結束任何 renderer | `cargo test -p browser --lib web_contents::tests::a_frame_sinks_bad_message_ends_its_renderer` |
| renderer 的端點：`BeginFrame`、context lost、像素還回來都給那個 local root（context lost 由 Viz 告訴那個 process 的每個 sink，已決定的事項第 10 條） | `cargo test -p browser --test it multi_local_root::`；`cargo test -p shell --test it hot_paths::ten_frames` |
| headless、視窗的 Viz、工具列照舊：第一個 frame、frame token、像素還回來、工具列的 `BeginFrame` | `cargo test -p shell --lib headless::`、`cargo test -p shell --test it windowless::`、`cargo test -p shell --test it browser_view::` |
| 截圖是回答的訊息：Browser 編的號碼、`BigBuffer` 的像素；只回給要的那一個、只回一次，長度不對的是「沒有結果」，不認得的號碼丟掉，Viz 不在了時等著的拿到「沒有結果」 | `cargo test -p browser --lib gpu_host::`、`cargo test -p viz --lib thread::`、`cargo test -p shell --test it windowless::a_copy_waiting_at_shutdown_gets_none` |
| device 遺失經過登記的端點：換了新的 device 時每個 sink 聽到一次，記憶體不夠時那個 process 的每個 sink 聽到一次、別的 process 的沒有；工具列的端點叫 embedder；headless 照樣告訴自己的 client | `cargo test -p viz --lib thread::a_new_device_is_every_clients_context_lost`、`thread::the_thread_tells_a_client_of_an_image_not_made`、`cargo test -p shell --test it browser_view::the_toolbar_is_drawn_again_when_the_gpu_is_lost`、`cargo test -p shell --lib headless::` |
| Viz 畫不了、GPU 的資訊是給 Browser 的訊息，畫不了時 machopo 結束 | `cargo test -p viz --lib thread::the_browser_hears_viz_cant_draw`、`cargo test -p browser --lib gpu_host::the_gpu_is_as_viz_last_said`、`cargo test -p shell --test it windowless::viz_that_cant_draw_ends_the_run` |
| `protocol::viz` 不剩 callback 和 `Vec<u8>` | `python3 scripts/sanity.py boundary`、`cargo test -p protocol --test it boundary::` |
| 行為不變 | `python3 scripts/test.py scenarios`、`python3 scripts/test.py scenarios --window` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1 階段開始前：表加一把鎖的成本（2026-12-19，Linux，24 核）

決定 host 的形狀時量的（`README.md` 的已決定的事項第 6 條），一個單獨的 Rust 程式（`rustc -O`），不是 machopo 裡的量測；跑三次：

| 情況 | 每次 |
| --- | --- |
| 只查表（32 筆的 `HashMap`），不鎖 | 4.5 到 5.1 ns |
| `std::sync::RwLock` 讀鎖加查表，一條 thread | 11.7 到 16.8 ns |
| 兩條 thread 不停地同時讀 | 37.8 到 38.2 ns |
| 同上，加上每 1 ms 寫一次 | 39.1 到 41.9 ns |
| 參考：`bench.py ipc` 的 `websocket-small-messages`（一則小訊息到自己一個 process 的 renderer，2026-12-19 的 `compare.md`） | 2.7 µs |

鎖每則多 7 到 35 ns。最後選的做法沒有這把鎖，不選它的理由是擁有方式，不是這個成本。

### 第 2 階段開始前：截圖的編碼要多久（2026-12-20，Linux，24 核）

決定截圖的 callback 在哪條 thread 上跑時量的（`README.md` 的已決定的事項第 9 條）：一個單獨的 Rust 程式，和 machopo 同版本的 `png`（0.18.1）、`base64`（0.22.1），照 `shell::headless::encode_png` 和 `automation_session.rs` 的 `copy_page`、`copy_output` 做；dev 照 machopo 的設定（自己的程式 opt-level 1、依賴 2）。圖是真視窗情境的兩張截圖（網頁的畫面），各跑 7 次：

| | 800×600 | 1365×1024 |
| --- | --- | --- |
| `Page.captureScreenshot`（裁切、PNG、base64），dev | 6.4 到 9.9 ms（中位數 6.5） | 25.9 到 28.2 ms（中位數 26.1） |
| 同上，release | 4.0 到 9.3 ms（中位數 8.7） | 18.1 到 19.2 ms（中位數 18.3） |
| `Machopo.captureWindow`（原始像素的 base64），中位數 | 0.8 ms（dev）、1.7 ms（release） | 3.4 ms（dev）、2.8 ms（release） |

情境的 `wait-change` 約每 16 ms 截一次再等下一個 frame（`automation.rs` 的 `POLL`），約 33 ms 一次，`captureWindow` 放在 UI thread 上時約佔它一成。

### 第 1 步：Viz 往外的訊息和 host（2026-12-20，Linux，24 核，AMD Radeon 890M，Wayland）

- **做的**：`BeginFrameObserver` 的六個 closure 和啟動時交進去的 hit test closure 換成兩種訊息：給 client 的（`CompositorFrameSinkClientMsg`）經過 `RegisterFrameSinkId` 帶的端點（`FrameSinkClient`）送；給 Browser 的（`VizHostMsg`）經過 embedder 給 Viz 的那條路（`viz::FrameSinkManagerClient`）丟到 UI thread，`browser::viz_host_event` 照 sink 的號碼交給分頁。`viz::Display` 回傳 `VizHostMsg`，各個驅動它的地方不再各留一份 `first_frames`。`sanity.py boundary` 的例外只剩 client 的端點。
- **做的時候改的設計**（都寫回 `README.md` 了）：
  - sink 不另外放表（已決定的事項第 8 條）。
  - `Display` 原本只說登記了的 sink 的 activation：視窗的 root 不登記，它的 activation 回傳空的，Viz 的 thread 照「回傳是不是空的」決定要不要先更新 hit test，這樣 root 單獨 activation 時 hit test 要等到下一輪才更新。改成每個 activation 都說，不是分頁的 sink 由 Browser 不理（`client_id` 0 的在 `viz_host_event` 就丟掉，不叫醒 UI thread）。
- **新的測試**：
  - `protocol` 的 `boundary::what_viz_tells_the_client_and_the_browser_round_trips`。
  - `viz` 的 `display::tests::the_browser_hears_a_sinks_first_frame_once_and_each_token`。
  - `browser` 的 `web_contents::tests::what_viz_tells_the_browser_goes_to_the_tab_whose_sink_it_names`、`a_frame_sinks_bad_message_ends_its_renderer`。
  - 原本的 `viz` 的 `thread::` 的 17 個、`shell` 的 `headless::`、14 個自己跑 Viz 的測試檔改成新的介面，斷言照舊（第一個 frame、token、hit test、像素還回來）。
- **mutation test**（`rfcs/0247-viz-process-boundary/mutants-stage1.toml`，26 條）：
  - 24 條第一次就抓到：`Display` 每次都當第一次、作廢時不忘、壞訊息和 context lost 沒說；Viz 的 thread 先說 token 再更新 hit test、什麼都不說、hit test 的資料沒送、登記的 client 收不到 `BeginFrame`、`CrGpuMain` 不還像素、拒絕的 image 的壞訊息沒說、wgpu 做不出來時沒告訴 client；分送的分頁差一號、hit test 送到分頁、壞訊息不結束 renderer 或用錯原因、找不到 speculative 的 local root 的 sink；renderer 的端點丟掉 `BeginFrame`、丟掉 context lost、context lost 只給一個 local root；headless 什麼都不說、不還像素；視窗的 Viz 什麼都不說；工具列收不到 `BeginFrame`、像素不回到池子。
  - 「renderer 的端點丟掉像素還回來」第一次指的測試錯了（`browser` 的 `navigation::`，它的假 Viz 自己經過分頁的端點還像素，不經過 renderer 的那一個）；改用數那則訊息的 `shell` 的 `hot_paths::ten_frames` 之後抓到。
  - 沒抓到 1 條，等價：headless 從回傳裡找 root 的 token 時拿第一個而不是最後一個。`SurfaceAggregator::activate_queue` 一次呼叫裡每個 sink 最多 activation 一次（一開始的那一個先清掉自己的 pending，之後排進來的是 `take()` 出來的 pending），所以一份回傳裡 root 的 `FrameTokenChanged` 最多一則。
  - 跑完檔案都還原了（`git status` 和跑之前一樣）。
- **找到的 bug**：
  - `browser` 的 `navigation::the_renderer_going_is_the_last_message` 在改的時候失敗：測試的分頁和假 Viz 各拿著一個給 Browser 的 `Sender`，分頁關掉之後通道一直不斷，測試等不到「renderer 走了是最後一則」。改成測試拿 `Weak`，強的那一個由分頁的 callback 拿著（`WebContents::shut_down` 時放掉），和 embedder 一樣。
  - `scroll-experience` 情境在真視窗裡每次都失敗（第 14 行，游標一直是 text）：它在 x=795 找右邊緣的捲軸，卻沒寫 `window size=800x600`；沒有平台視窗時預設就是 800×600 所以通過，真視窗是這台視窗自己的預設大小（1365 寬）。`main` 上就有，和這一步無關；補上那一行之後兩種都過，看過真視窗的 `scrollbar-hovered.png`（右邊緣的捲軸展開了）。
- **不穩定的測試**：第一次 `cargo test --workspace` 時 `shell` 的 `lazy_images::which_lazy_images_load` 失敗一次（`assert_no_dom_task_lost`），`docs/test-gaps.md` 已經記著，`main` 上也會；`--no-fail-fast` 重跑整套都過。
- **跑過的**：
  - `cargo test --workspace --no-fail-fast`：8555 個通過、2 個 ignored、0 個失敗。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`：過（clippy 抓到兩個：`viz` 測試裡太複雜的型別改用 `FrameSinkManagerClient`，`shell` 的 `workers.rs` 的假 Viz 的參數太多，收成一個 struct）。
  - `python3 scripts/sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs；`python3 scripts/protocol_overview.py --check`：過。
  - `python3 scripts/test.py scenarios`：152 次，0 個失敗。
  - `python3 scripts/test.py scenarios --window`：115 次，1 個失敗（上面的 `scroll-experience`，修好後重跑過）；pipe 和平台層的測試過。

### 第 2 步：剩下的 closure 和共用的東西（2026-12-20，Linux，24 核，AMD Radeon 890M，Wayland）

- **做的**：
  - 截圖：`DisplayMsg::RequestCopyOfOutput` 只帶 Browser 編的號碼（`CopyOutputRequestId`），`CrGpuMain` 把結果（像素是 `BigBuffer`）當成 `VizHostMsg::CopyOutputResult` 丟到 UI thread。`browser::GpuHost`（Chromium 的 `viz::GpuHostImpl`，`BrowserWindow` 拿著）留著號碼到 callback 的表：長度不是寬乘高乘 4 的當成沒有結果，不認得的號碼丟掉，Viz 不在了（送不出去、`BrowserWindow::shutdown`、host 丟掉）時等著的拿到沒有結果。automation 的截圖在 UI thread 的 callback 裡裁切、編碼（已決定的事項第 9 條）。`viz::Display` 的截圖改成給號碼、之後 `take_copy_results`。
  - device 遺失（已決定的事項第 10 條）：`ContextProvider`、`ContextLostObserver`、`GpuSharedImages` 的 observer、`RenderProcessHost` 的 `ContextLostForwarder`、`window.rs` 的 `ToolbarContextLost`、`windowless.rs` 的 `SendContextLost` 和各處的 `gpu` 參數拿掉。`WgpuRenderer` 換了 device 時記下來（`DirectRenderer::took_new_device`），`CrGpuMain` 畫完看到就告訴 `VizCompositorThread`（`GpuToViz::NewDevice`），它經過每個登記的端點送 `ContextLost`；記憶體不夠時告訴那個 process 的每個 sink（`Display::sinks_in_process_of`）。renderer 的端點送給自己那個 local root，compositor 拿掉「沒有 local root 就給每一個」的路；工具列的端點叫 embedder 的 callback（`UiFrameSinkEvent`，`BrowserView::new_with_begin_frame` 改名 `new_with_ui_frame_sink`）。headless 自己驅動的 `Display` 畫完時看 `took_new_device`，告訴自己的 client。
  - `on_failure` 換成 `VizHostMsg::GpuFailed`（`DirectRenderer::take_failure`，`CrGpuMain` 畫完看），建不起 renderer 時也送；`BrowserWindow::on_contents_event` 回 `Err`，沒有平台視窗的回 `Ended::GpuFailed`，視窗收尾、以結束碼 1 結束。
  - `GpuInfo`：`CrGpuMain` 開始時和換了 device 時說，`SystemInfo.getInfo` 問 `BrowserWindow::gpu_info`；`viz::gpu_context::adapter_info()` 沒有人用了，拿掉。
  - `sanity.py`：`protocol::viz` 的例外只剩 client 的端點，`Vec<u8>` 的例外拿掉，沒有 `MaxWireLen` 的清單拿掉 `CopyOutputRequest`、加上 `GpuInfo`，renderer 這一側禁止的名字只剩 `VizMsg`；兩個只能變短的計數跟著變少（`render_process_host.rs` 的 `let_underscore_must_use` 8 → 7、`windowless.rs` 的無界 channel 7 → 5）。
- **行為的改變**：
  - 工具列的 shared image 因為記憶體不夠被拒絕時，現在也聽到 context lost、重新 raster（原本沒有人告訴它，`docs/limitations.md` 的那一句拿掉）。
  - 視窗一開始就建不起 renderer 時，原本 Viz 的 thread 結束、視窗留著不畫；現在和 device 重建不了一樣，machopo 收尾、以結束碼 1 結束。沒有平台視窗的原本靠通道斷了結束，現在也是 `Ended::GpuFailed`。
  - 一個 process 的記憶體不夠時，原本 renderer 的端點送「沒有 local root」的 `ContextLost`、由 compositor 給每個 local root；現在 Viz 告訴那個 process 的每個 sink，各自送給自己的 local root，結果一樣（每個 local root 聽到一次）。
- **新的測試**：
  - `protocol` 的 `boundary::what_viz_tells_the_client_and_the_browser_round_trips` 加上三種新的訊息，`CopyOutputRequestId` 加進 `crosses_wire`。
  - `viz` 的 `thread::a_new_device_is_every_clients_context_lost`、`thread::the_browser_hears_viz_cant_draw`；`thread::the_thread_tells_a_client_of_an_image_not_made` 加上同一個 process 的子 frame 的 sink（也聽到）。`wgpu_renderer` 的 observer 的測試換成 `took_new_device`、`take_failure`。
  - `browser` 的 `gpu_host::` 4 個；`web_contents::tests::what_viz_tells_the_browser_goes_to_the_tab_whose_sink_it_names` 加上新的三種。
  - `compositor` 的 `proxy_main` 的三個測試改成每個 local root 各自聽到；沒有 local root 的丟掉，告訴 B 時 A 沒有聽到（照因果等）。
  - `shell` 的 `windowless::viz_that_cant_draw_ends_the_run`、`windowless::a_copy_waiting_at_shutdown_gets_none`；`headless::apply_headless_activated_tracks_root_activation_and_skips_pending` 加上換了 device 時每個 client 聽到；`browser_view::the_toolbar_is_drawn_again_when_the_gpu_is_lost` 改成經過工具列的端點。
  - `browser` 的 `multi_local_root::viz_tells_the_renderer_process_of_images_not_made_*` 改成經過每個 sink 自己的端點（Viz 現在各自告訴它們）；`navigation`、`renderer_process` 的 GPU 遺失的測試改成經過分頁的端點。
- **mutation test**（`rfcs/0247-viz-process-boundary/mutants-stage2.toml`，32 條）：
  - 30 條第一次就抓到：記憶體不夠時只告訴一個 client、告訴每個 process 的；`CrGpuMain` 開始時和換了 device 時不說 GPU、不告訴 Viz 的 thread 換了 device；換了 device 時不告訴 client、只告訴一個；畫不了、建不起 renderer 時不說；截圖不回、沒畫出來時不再要；renderer 每次失敗都說、不記換了 device、記了不清、失敗說兩次；`GpuHost` 不看長度、一個像素算 3 個位元組、Viz 不在時留著等的、送不出去時不回、不回傳失敗、不留 GPU 的資訊；分送時截圖、失敗、GPU 的資訊沒有人收；renderer 的端點送「沒有 local root」的 context lost；compositor 把沒有 local root 的 context lost 給每一個；工具列的 embedder 沒聽到 context lost；收尾時等著的截圖不回；headless 換了 device 時不告訴 client、不留第一個截圖。
  - 2 條第一次 hung（跑到 900 秒的期限）：`BrowserWindow::on_contents_event` 不回 `Err`、`windowless::drive` 看到 `Err` 照樣繼續。`viz_that_cant_draw_ends_the_run` 送完失敗之後通道還開著，`drive` 沒有別的理由停；改成送完就放掉送的一端（照常的話失敗在通道斷之前讀到），兩條都變成失敗、抓到。
  - 跑完檔案都還原了（每條的 `from` 都還在原處各一次，原檔的目錄是空的）。
- **只靠審查的**：視窗把 `UiFrameSinkEvent` 轉成 `ShellEvent`、`Err` 時收尾（`docs/test-gaps.md` 的兩列跟著改）；「同一個 process 裡不編碼」照測試計畫加進 `docs/test-gaps.md` 的「缺少的工具和檢查」。
- **跑過的**：
  - `cargo test --workspace --no-fail-fast`：8562 個通過、2 個 ignored、0 個失敗。
  - `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`：過（clippy 抓到一個：`shell` 的 `windowless.rs` 測試裡 `browser()` 的回傳型別太複雜，收成一個 `type`）。
  - `python3 scripts/sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs；`python3 scripts/sanity_boundary_test.py`；`python3 scripts/protocol_overview.py --check`：過。
  - `python3 scripts/test.py scenarios`：152 次，0 個失敗。
  - `python3 scripts/test.py scenarios --window`：115 次，0 個失敗；pipe 和平台層的測試過。看過 `gpu-crash` 的 `recovered.png`：`about:gpucrash` 之後分頁列、工具列和網頁都重新畫出來了（工具列經過它的端點聽到 context lost）。

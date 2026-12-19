# RFC 0247 的進度：Viz 的邊界能過 process

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 Viz 往外的訊息和 host | ✅ | 2026-12-20 |
| 2 剩下的 closure 和共用的東西 | | |
| 3 child 的種類和 launcher | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| Viz 往外說的兩種訊息（給 client 的、給 Browser 的）能序列化，每個 variant 編了再解回來一樣 | `cargo test -p protocol --test it boundary::what_viz_tells_the_client_and_the_browser_round_trips`、`python3 scripts/sanity.py boundary`（`protocol::viz` 只剩 client 的端點一項例外） |
| `Display` 判斷第一次 activation：每個 sink 一次、每個 frame 的 token 都說，作廢之後再登記時再說一次 | `cargo test -p viz --lib display::tests::the_browser_hears_a_sinks_first_frame_once_and_each_token` |
| Viz 的 thread：給 client 的經過登記時給的端點（`BeginFrame`、像素還回來、context lost、做不出來的 image），給 Browser 的經過 host（activation、hit test 先更新再說 token、壞訊息） | `cargo test -p viz --lib thread::` |
| 給 Browser 的照 sink 的號碼到分頁，Browser 自己的沒有人收，hit test 給 embedder | `cargo test -p browser --lib web_contents::tests::what_viz_tells_the_browser_goes_to_the_tab_whose_sink_it_names` |
| sink 的壞訊息結束用那個 sink 的 renderer（現在的或 speculative 的 local root），不是分頁的 sink 的不結束任何 renderer | `cargo test -p browser --lib web_contents::tests::a_frame_sinks_bad_message_ends_its_renderer` |
| renderer 的端點：`BeginFrame` 給那個 local root、context lost 給那個 process 的每個 local root；像素還回來給那個 local root | `cargo test -p browser --test it multi_local_root::`；`cargo test -p shell --test it hot_paths::ten_frames` |
| headless、視窗的 Viz、工具列照舊：第一個 frame、frame token、像素還回來、工具列的 `BeginFrame` | `cargo test -p shell --lib headless::`、`cargo test -p shell --test it windowless::`、`cargo test -p shell --test it browser_view::` |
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

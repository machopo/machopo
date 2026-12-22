# RFC 0250 的進度：GPU process

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-20

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 GPU process 起得來（沒有平台視窗；renderer 的 frame 經過 Browser） | ✅ | 2026-12-20 |
| 2a 授權變成訊息，檢查搬到 Viz（frame 照舊經過 Browser） | ✅ | 2026-12-20 |
| 2b renderer 直連 | ✅ | 2026-12-20 |
| 2c 收尾：拿掉第 1 階段的複製、fuzzer、量測 | ✅ | 2026-12-20 |
| 3a macOS 的視窗：交畫面（VSync 先用 GPU process 的計時器） | ✅ | 2026-12-20 |
| 3b macOS 的視窗：VSync 轉送和收尾 | ✅ | 2026-12-20 |
| 4a `sunaba` 的 IOKit probe | ✅ | 2026-12-20 |
| 4b macOS 的 GPU process 的 sandbox | ✅ | 2026-12-21 |
| 5a 重開 | ✅ | 2026-12-21 |
| 5b 卡住：watchdog | ✅ | 2026-12-21 |
| 5c 退回 thread 模式 | ✅ | 2026-12-21 |
| 5d macOS 的預設換過來 | ✅ | 2026-12-21 |
| 6a 不分平台的部分在 Linux 上跑過 | ✅ | 2026-12-21 |
| 6b Wayland 交畫面的原型 | ✅ | 2026-12-21 |
| 6c `ipc` 的 child 往 host 交 handle（Linux） | ✅ | 2026-12-21 |
| 6d Wayland 的視窗：交畫面和 VSync | ✅ | 2026-12-21 |
| 6e1 `sunaba` 的「有多條 thread 時進」 | ✅（`sunaba` 0.1.3） | 2026-12-21 |
| 6e2 Linux 的 GPU process 的 sandbox | ✅ | 2026-12-21 |
| 6f Linux 的預設換過來 | ✅ | 2026-12-22 |
| 7a 不分平台的部分在 Windows 上跑過 | ✅ | 2026-12-22 |
| 7b Windows 交畫面的原型 | ✅ | 2026-12-22 |
| 7c1 Windows 的視窗：thread 模式畫在 composition surface 的 handle 上 | ✅ | 2026-12-22 |
| 7c2 Windows 的視窗：GPU process 的交畫面和 VSync | ✅ | 2026-12-22 |
| 7d1 `sunaba` 把第一條 thread 的 token 交給別的 thread | ✅（`sunaba` 0.1.4） | 2026-12-22 |
| 7d2 Windows 的 GPU process 的 sandbox | ✅ | 2026-12-22 |
| 7e Windows 的預設換過來 | 做完，等審核 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| Browser 啟動真的 GPU process（測試把自己的執行檔再跑一次）：登記 sink、送 frame 和 shared image（像素放進通道的 region）、讀回截圖看像素；client 收到 Viz 對它說的（`BeginFrame`、像素還回來）；sink 的 client 的一端註冊時留著、invalidate 和沒送出去時放掉；machopo 結束時 GPU process 自己結束、不算失敗 | `cargo test -p browser --test it gpu_process::` |
| GPU process 不在了、送了不是 Viz 的訊息、hit test 超過上限時是 Viz 畫不了（`GpuFailed` 一次），GPU process 當場 kill、不等 | 同上的 `a_gpu_process_gone_or_bad_is_viz_failing` |
| 沒有平台視窗的瀏覽器用 GPU process（`machopo --type=gpu`）畫：點得到網頁的元素（hit test 從 GPU process 來）、截圖是畫出來的；給錯執行檔時啟動失敗；不給時沒有 GPU process | `cargo test -p shell --test it windowless::viz_in_a_gpu_process_draws_the_window` |
| 開關：`--gpu-process`、`--in-process-gpu`、`--single-process` 的組合，互相衝突的是錯誤；有平台視窗時 `--gpu-process` 只在視窗顯示得出另一個 process 畫的時候行（macOS 查私有的 API，Linux 查 kernel 和 Wayland 的 compositor），不行時以 2 結束、說少了什麼和 `--in-process-gpu` | `cargo test -p shell --bin machopo where_viz_runs` |
| 什麼都不給時照平台的預設（已決定的事項第 48、56 條）：三個平台上開視窗和沒有平台視窗的都是 GPU process；macOS 上視窗顯示不出另一個 process 畫的（少了私有的 API）時預設的一開始就是 thread、記一行 warning 說為什麼，Linux 上不開視窗（第 79 條，下面），Windows 上設了 `WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 時也是 thread（第 101 條） | `cargo test -p shell --test it automation_pipe::told_nothing_viz_runs_where_the_platform_has_it`、`cargo test -p shell --bin machopo where_viz_runs` |
| macOS 的視窗由 GPU process 畫（已決定的事項第 25 到 30 條）：沒有 `NSApplication` 的 thread 建得出 `CAContext`，layer 的大小（點）、`contentsScale`、gravity、底色對；新的大小和 scale 跟著那個大小的 frame 送出，每一種 layer 的改動都 flush；Browser 那一半換 `CALayerHost`、只認翻轉的 layer；GPU process 告訴 Browser context 的號碼，Browser 記著最後一個；`Resize` 帶視窗自己的 scale（不是 `--scale`），只有 scale 變了也送 | `cargo test -p viz_platform --lib macos::remote_layer::`、`cargo test -p viz --lib -- a_resize_reaches_the_renderer_with_the_windows_scale a_presenter_is_told_the_windows_scale_with_its_size`、`cargo test -p browser --lib -- gpu_host:: web_contents::`、`cargo test -p shell --test it -- windowless::viz_is_told_the_windows_own_scale_with_the_outputs_size windowless::a_gpu_process_says_where_it_draws_the_window` |
| macOS 的視窗的 VSync 留在 Browser、每一拍送給 GPU process（已決定的事項第 24、30 條）：Viz 開始和不再需要 `BeginFrame` 時告訴 Browser、Browser 照著開關 display link（只在改變時）；display link 的一拍設了轉送就只送到那裡；拍子在共用時鐘上的時間換成 GPU process 的、間隔夾到螢幕有的範圍；不能轉送的來源 Browser 不留、GPU process 自己用 60 Hz；Viz 不在了 Browser 放掉 display link | `cargo test -p viz_platform --lib vsync`、`cargo test -p viz --lib viz_main::`、`cargo test -p browser --lib -- gpu_host:: web_contents::`、`cargo test -p browser --test it gpu_process::`、`cargo test -p ipc --test it time_ticks` |
| macOS 的真視窗用 GPU process 跑整套情境；內容真的上了螢幕靠人看（已決定的事項第 31 條） | `python3 scripts/test.py scenarios --window`（macOS 上沒給選項就是 GPU process）；開 `machopo --gpu-process` 的視窗看（`docs/test-gaps.md` 的那一列寫了看什麼） |
| macOS 的 renderer 打不開任何 IOKit 的 user client：GPU 的 surface、輸入裝置、電源管理的都不行（`sunaba` 的 probe 會試 IOKit，已決定的事項第 38 條） | `cargo test -p shell --test it renderer_sandbox_macos::a_renderer_opens_no_iokit_user_client`；`sunaba` 的 `macos::an_iokit_user_client_is_opened_only_of_a_class_the_profile_allows` |
| macOS 的 GPU process 在 sandbox 裡（`main` 一開始就進，`--no-sandbox` 時不進），畫出來的和不在 sandbox 裡的一樣；打得開 GPU 和 IOSurface 的 IOKit user client，打不開輸入裝置、電源管理、keychain 的；找得到 Core Animation 和 window server，找不到偏好設定、pasteboard、字型、通知、keychain、analytics、隱私的服務；讀得到全域的偏好設定和執行檔，讀不到使用者的檔案和執行檔的目錄裡的其他東西；只寫得了 Metal 的快取裡 Metal 取的名字的檔案；碰不到網路、別的 process、共用記憶體；讀得到 Metal 問的 sysctl，讀不到認得出機器的；環境只有清單上的（已決定的事項第 33 到 37 條） | `cargo test -p shell --test it gpu_sandbox_macos::`、`cargo test -p shell --lib gpu_sandbox`、`cargo test -p viz_platform --lib the_user_cache` |
| `SystemInfo.getProcessInfo` 列出 GPU process（`GPU`，Chrome 的寫法） | `cargo test -p shell --test it automation_pipe::the_process_info_tells_the_gpu_process` |
| Viz 告訴 Browser 的（hit test 4,096 個 region、字串 1 KiB、截圖 `MAX_COPY_OUTPUT_BYTES`）和 Browser 告訴 GPU process 的（shared image 一塊 tile）有上限，超過的建不出來也讀不出來；每個 variant 過得去 | `cargo test -p protocol --test it boundary::`、`cargo test -p protocol --lib bounded::` |
| GPU process 送給 Browser 的任何訊息（照型別產生、名字大多是 Browser 告訴 Viz 的，或原樣的位元組）都不讓 Browser panic；Viz 失敗、壞訊息結束 GPU process，之後它送的沒有人收 | `cargo test -p browser --test it gpu_message_fuzz::`；`python3 scripts/test.py browser fuzz` |
| 情境、reftest、WPT 用 GPU process 跑，結果和 thread 一樣 | `python3 scripts/test.py scenarios`、`python3 scripts/test.py reftest`、`python3 scripts/test.py wpt <目錄>`（沒給選項就是 GPU process），和同樣加上 `--in-process-gpu` 的 |
| 每個跑 machopo 執行檔的地方明確設 Viz 在哪裡（已決定的事項第 49、56 條）：`test.py` 沒給選項時那種跑法有 GPU process 就設 `MACHOPO_GPU_PROCESS=1`（`--single-process` 沒有，照預設），`--gpu-process` 和 `--single-process` 一起給時擋下；啟動 machopo 的 cargo test 沒給的加 `--gpu-process`；`windowless` 的測試用 machopo 執行檔當 GPU process；`bench.py` 的工具給 `--gpu-process`（`--in-process-gpu` 時 thread），不認得的舊版本不給，記憶體的合計算進 GPU process 的，報告寫明 Viz 在哪裡；`nightly.yml` 手動開始時可以選 thread | `python3 scripts/viz_mode_test.py`、`python3 scripts/bench/speedometer/speedometer_test.py`、`python3 scripts/bench/raster/raster_test.py`、`python3 scripts/bench/ipc/ipc_test.py`、`cargo test -p shell --test it`（`automation_pipe::the_process_info_tells_the_browser_and_each_renderer`、`trace::`、`hot_paths::` 看得到 GPU process） |
| renderer process 送給 Viz 的照 Browser 告訴 Viz 的授權查（兩種模式都是）：sink 是那個 process 的才收；嵌的 surface（quad、hit test、等著的）要是給過的 token，撤銷之後還在路上的照收、frame 說聽到了才放掉；退休的 sink 的訊息丟掉，process 回 ack 之後再送的是壞訊息；Viz 查到的告訴 Browser、Browser 結束那個 renderer、Viz 之後丟掉它送的；process 的兩端都結束了 Viz 才忘掉它的授權 | `cargo test -p viz --lib -- sink_auth:: thread::`、`cargo test -p browser --test it renderer_process::`、`cargo test -p browser --lib -- render_process_host:: web_contents::` |
| GPU 是 process 時 renderer process 和它之間有自己的通道（Browser 啟動 renderer 時建、兩端分別交出去）：frame、tile 的像素（region 由 GPU process 給）和收回退休 sink 的 ack 直接到 GPU process，Viz 對它的 sink 說的從同一條通道回到 compositor thread、交給畫進那個 sink 的 local root；renderer 等 GPU process 有了它知道的授權才送，通道來之前、號碼對不上時留在自己這邊；通道上的壞訊息、不讀的 renderer 由 GPU process 告訴 Browser，Browser 結束它 | `cargo test -p protocol --lib frame_sink_channel::`、`cargo test -p viz --lib viz_main::`、`cargo test -p compositor --lib proxy_main::`、`cargo test -p browser --lib render_process_host::`、`cargo test -p browser --test it renderer_process::`、`cargo test -p browser --test it site_per_process::a_renderer_process_tells_viz_the_epoch_it_acknowledged`、`cargo test -p shell --test it automation_pipe::renderers_draw_by_their_own_channels_to_a_gpu_process` |
| GPU 是 process 時 renderer 的 frame 不經過 Browser 的 IO thread：第 1 階段的複製拿掉了，renderer 從控制通道送 frame 或 ack 給 Browser 是壞訊息（`Channel`）；`ToGpu` 沒有 renderer 的訊息，`VizSender` 拒絕；建不出或交不出直連通道的 renderer 不啟動、已經起來的 process 被結束（已決定的事項第 8、18 到 20 條） | `cargo test -p browser --test it renderer_process::`、`cargo test -p protocol --test it boundary::what_the_browser_tells_a_gpu_process_is_its_message` |
| renderer 從直連通道送的任何訊息（照型別產生、sink 大多是給過的，或原樣的位元組），和 Browser 的授權交錯，都不讓 GPU process 的 IO thread panic；Viz 收下的只有給過它的 sink 的，回報的只有送的那個 process，Viz 還沒拿到授權就送來的被回報，renderer 聽到的授權號碼照順序 | `cargo test -p browser --test it renderer_to_gpu_fuzz::`；`python3 scripts/test.py browser fuzz` |
| 跑起來之後才不在的 GPU process（當掉、被 kill、送了壞訊息、不讀通道、說 Viz 畫不了）由一個新的取代（已決定的事項第 40、41 條）：說過用什麼 GPU 畫才算跑起來，之前就不在的不重開；最近的第 3 次不重開，每 5 分鐘原諒一次；「Viz 畫不了」一條通道只說一次、是最後一則；新的畫進原本的輸出（大小、scale、底色）；等著的截圖拿到 `None`，舊的說的（`GpuInfo`）不算了；display 的拍子停到新的要 | `cargo test -p browser --lib gpu_host::`、`cargo test -p browser --test it gpu_process::a_gpu_process_that_crashed_is_started_again_and_draws` |
| 每一份 `VizSender` 共用往 Viz 的路，重開時換到新的；machopo 結束和最後一次失敗時換成不在了：之後每一份送的都立刻失敗、VSync 不轉送，仍記得它是 process，之後才啟動的 renderer 沒有直連的通道就不啟動（已決定的事項第 43 條） | `cargo test -p protocol --lib viz::tests::a_way_to_viz_gone_for_good_is_gone_for_every_copy`、`cargo test -p browser --lib gpu_host::`、`cargo test -p browser --test it renderer_process::a_renderer_with_no_channel_to_the_gpu_process_doesnt_start` |
| 新的 GPU process 照順序被告知 Viz 該記得的（已決定的事項第 44 到 46、51 條）：`GpuInit`；視窗的 UI 的 sink 和它嵌的；每個分頁的 sink（和重開前登記著的一樣）在 hierarchy 之前；每個 renderer process 的授權從 0 數，sink 在嵌入之前，還沒 ack 的退休先給再退休，撤銷過的 parent 先說撤銷到第幾號；之後 renderer 拿到新的通道，帶著授權的數目。新的 Viz 收到撤銷之前畫的、嵌了它不認得的 surface 的 frame 時丟掉，不當壞訊息 | `cargo test -p browser --lib -- host_frame_sinks:: render_process_host::`、`cargo test -p browser --test it -- site_per_process::a_gpu_process_started_again site_per_process::a_renderer_process_tells_viz_the_epoch_it_acknowledged renderer_process::a_renderer_is_given_a_channel_to_a_gpu_process_started_again_with_its_grants`、`cargo test -p shell --test it browser_view::a_gpu_process_started_again_is_told_the_windows_sink_again`、`cargo test -p viz --lib sink_auth::` |
| renderer 在新的通道上重畫全部，Browser 的 UI 也是：舊通道的晚到的不算、等著它的丟掉、最後的 ack 重送；不指定 local root 的 `ContextLost` 交給每個 local root；compositor 重新要 `BeginFrame`；renderer 還是原來的 process | `cargo test -p protocol --lib frame_sink_channel::`、`cargo test -p compositor --lib -- proxy_main:: single_thread_proxy::`、`cargo test -p shell --test it automation_pipe::renderers_draw_again_by_new_channels_to_a_gpu_process_started_again`、`python3 scripts/test.py scenarios --gpu-process gpu-crash` |
| `about:gpucrash` 讓 GPU process 當掉（Viz 是 thread 時不做），`about:gpulost` 讓 Viz 的 GPU device 遺失；只在使用者自己導覽時，不導覽（已決定的事項第 47 條） | `cargo test -p browser --test it navigation::the_gpu_`、`python3 scripts/test.py scenarios gpu-crash gpu-lost`（三種跑法：預設、`--gpu-process`、`--window --gpu-process`） |
| GPU process 的 watchdog 看 Viz 的兩條 thread（已決定的事項第 42、52 條）：一條 thread 在一個工作裡、到下一次檢查還在同一個的就是卡住，以 6 結束 process；等下一件事時不在工作裡，`CrGpuMain` 建 device 和關掉 renderer 時在；晚了 5 秒以上的檢查不算，睡過之後的下一次等兩倍；丟掉 watchdog 時它當場停 | `cargo test -p viz --lib gpu_watchdog:: thread::` |
| `about:gpuhang` 讓 GPU process 的 `CrGpuMain` 卡住，watchdog 結束它，Browser 換一個新的、頁面重畫，log 說是卡住（`hung=true`）；Viz 是 thread 時不做；只在使用者自己導覽時（已決定的事項第 47 條） | `cargo test -p shell --test it automation_pipe::a_gpu_process_that_hung_is_ended_by_its_watchdog_and_another_draws`、`cargo test -p browser --test it navigation::the_gpu_` |
| 開關（已決定的事項第 53 條）：`--gpu-watchdog-timeout-seconds=N`（從 1 開始的整數秒）、`--disable-gpu-watchdog`，一起給是錯誤；Browser 寫在 GPU process 的命令列上（預設的不寫），GPU process 讀回來；每種 build 都開 | `cargo test -p shell --bin machopo watchdog`、`cargo test -p shell --lib gpu_watchdog::`；端到端的同上一列（2 秒的期限在預設的 25 秒之前結束它） |
| 預設的 GPU process 退回 thread 模式（已決定的事項第 40、41 條）：最近第 3 次當掉、還沒說 `GpuInfo` 就失敗、重開時或啟動時開不起來，Viz 回到 Browser 的 process 裡（照那時的輸出、大小、scale 和底色，嵌入端做），這次執行不再開 GPU process，log 說一次原因；原本的 display 放掉、VSync 不再轉送；往 Viz 的每一份送端換成佇列；之後再失敗、或 Browser 裡的 Viz 做不出時 machopo 結束；`--gpu-process` 要的不退 | `cargo test -p browser --lib gpu_host::`、`cargo test -p browser --test it gpu_process::a_gpu_process_none_starts_again_in_place_of_falls_back_without_its_display`、`cargo test -p shell --bin machopo where_viz_runs`、`cargo test -p shell --test it windowless::a_gpu_process_by_default_that_cant_run_falls_back_to_viz_in_the_browser`、`python3 scripts/test.py scenarios gpu-fallback`、`python3 scripts/test.py scenarios --window gpu-fallback`（macOS 的視窗換回自己畫：當掉三次之後畫面照常、點得到） |
| 退了之後已經在跑的 renderer process 改經過 Browser 送（已決定的事項第 54 條）：授權不編號地重送、Browser 給 tile 的 region，renderer 關掉舊的通道、丟掉等著的、先送最後的 ack，之後來的通道不接；context lost 之後同一個 renderer 把頁面全部重畫；之後才啟動的 renderer 從一開始就經過 Browser；renderer 結束時 Viz 知道它的通道結束 | `cargo test -p protocol --lib frame_sink_channel:: viz::tests::a_way_to_viz_bound_to_a_queue_sends_there_from_every_copy`、`cargo test -p browser --test it renderer_process::once_no_gpu_process_runs_renderers_send_by_the_browser` |
| Linux 的 Wayland 視窗由 GPU process 畫（已決定的事項第 66 到 72 條）：GPU process 用 Vulkan 畫進自己配的 dmabuf（最多 3 個、要用時才配），交給 compositor 時 buffer 都收得下、沒有協定錯誤；Browser 交出去之前查 compositor 會查的（大小、plane、modifier、是不是 dmabuf、號碼不重複、最多 3 個），destroy 過的和沒有的不能顯示；compositor 放掉的回到做它的 GPU process，三個都沒回來時跳過 frame、回來時要 Viz 重畫；換了 GPU process 時舊的 buffer 在被換下來之後才銷毀、它說的不算；compositor 的 feedback 只讀合成用的那張 GPU 上 XRGB8888 的；視窗的 VSync 留在 Browser、每拍轉送 | `MACHOPO_WINDOW_TESTS=1 cargo test -p viz_platform --lib linux:: -- --test-threads=1`（開視窗的那個要這個環境變數，其他的沒有 compositor 時跳過） |
| Browser 告訴 GPU process 的：compositor 的 GPU 的 PCI 位址照 sysfs 和 wgpu 的寫法讀寫，modifier 不重複、沒有 INVALID、太多時 LINEAR 留著 | `cargo test -p protocol --lib gpu_channel::` |
| GPU process 選 compositor 合成用的那張 GPU（不選 CPU 的），device 共用給需要一樣的或什麼都不需要的視窗；Browser 說放掉的 buffer 交給 presenter，跳過 frame 之後回來的要 Viz 重畫 | `cargo test -p viz --lib -- gpu_context:: viz_main::` |
| Browser 把 GPU process 說的 buffer 交給視窗那一半，帶著是第幾個 GPU process；視窗那一半不收的是壞訊息，沒有視窗那一半的也是；Viz 失敗之後說的不算；結束、退回、一開始就起不來時關掉 | `cargo test -p browser --lib gpu_host::` |
| Linux 的 Wayland 視窗用 GPU process 跑整套情境，和 thread 模式一樣過；GPU process 不知道 buffer 回來時畫不出新的 frame（情境會失敗）；畫面真的上了螢幕、位置和 scale 對，靠截圖在本機看；拖拉改大小靠人看 | `python3 scripts/test.py scenarios --window --gpu-process`；開 `machopo --gpu-process` 的視窗看（`docs/test-gaps.md` 的那幾列寫了看什麼） |
| Linux 的 GPU process 在 sandbox 裡（已決定的事項第 73 到 77 條）：建好 device 之後才進，每一條 thread（驅動先建的也是）都是 `Seccomp: 2`、`NoNewPrivs: 1`，`--no-sandbox` 時都不是；畫出來的和不在 sandbox 裡的一樣 | `cargo test -p shell --test it gpu_sandbox_linux::every_thread_of_a_gpu_process_that_draws_is_in_the_sandbox` |
| 進去之前不讀 renderer 的通道：之前給的拿著，進了才讀；進去之前就在 sandbox 的（macOS）和 `--no-sandbox` 的馬上讀 | `cargo test -p viz --lib viz_main::`（`a_renderers_channel_is_read_only_once_the_channels_are_opened`、`a_renderers_channel_is_read_once_the_gpu_process_is_in_its_sandbox`） |
| policy（在呼叫的 thread、進去之前起的 thread、之後起的 thread 上試）：不開檔案、不看路徑（每個帶路徑的 system call 都回 `EACCES`，不結束）；連到 process 外面的、建 process 的、送 signal 給別人的以 `SIGSYS` 結束、stderr 說是哪一個；ioctl 只放行 DRM、dma-buf、udmabuf、NVIDIA 的類別和 `TCGETS`、`TCGETS2`，其他的（終端機的、socket 的、`FIOCLEX`）結束；Mesa 的 worker 改排程的三個回 `EPERM`；`fallocate` 只放行挖洞 | `cargo test -p shell --test it gpu_sandbox_linux::` |
| 進了 sandbox 的 GPU process 的 device 遺失時不在原地重建：Viz 說畫不了，Browser 換一個新的（log 說是被 kill，不是自己當掉），頁面重畫；`--no-sandbox` 的在原地重建、同一個 process | `cargo test -p viz --lib wgpu_renderer::drawing_tests::a_lost_device`、`cargo test -p shell --test it gpu_sandbox_linux::a_gpu_process_that_loses_its_device_in_the_sandbox_is_started_again` |
| Linux 的 GPU process 只拿到環境裡清單上的：renderer 的那份、圖形的開關的開頭、`HOME` 和 `XDG_` 的目錄；沒有秘密，沒有 `WAYLAND_DISPLAY`、`XDG_RUNTIME_DIR`（`--no-sandbox` 的也是） | `cargo test -p shell --test it gpu_sandbox_linux::a_gpu_process_has_only_the_listed_part_of_its_browsers_environment`、`cargo test -p shell --lib gpu_sandbox::` |
| Linux 的視窗只開在有那個模式要的協定的 Wayland compositor 上（已決定的事項第 79 條）：沒有 compositor（X11 的 session）時預設的、`--gpu-process`、`--in-process-gpu` 都不開視窗、以 2 結束、說少了什麼，不提 `--in-process-gpu`；只少了 GPU process 要的（Linux 6.0 以前、dmabuf 不到第 4 版）時預設的和 `--gpu-process` 以 2 結束、提 `--in-process-gpu`，thread 的開得了；少了子 surface 要的先說；沒有平台視窗的照樣跑 | `cargo test -p shell --test it window_linux::`、`cargo test -p shell --bin machopo where_viz_runs`、`cargo test -p viz_platform --lib dmabuf_host::tests::a_window_needs_the_subsurfaces_globals_and_a_gpu_process_dmabufs_too` |
| Linux 的 Wayland 視窗在預設的 GPU process 當掉三次時退回 thread 模式（已決定的事項第 80 條）：Viz 在 Browser 的 process 裡畫在新的子 surface 上，點得到，改大小之後照新的大小排版；`--gpu-process` 的不退；畫面真的換過來、拖拉改大小跟得上靠人看 | `python3 scripts/test.py scenarios --window gpu-fallback`；開 machopo 的視窗打三次 `about:gpucrash`（`docs/test-gaps.md` 的那一列寫了看什麼） |
| Linux 的真視窗用預設的 GPU process 跑整套情境，thread 模式也跑一次 | `python3 scripts/test.py scenarios --window`、同樣加上 `--in-process-gpu` |
| Linux 上 GPU process 畫的視窗，Browser 不載入 GPU 的驅動（沒有 `libvulkan`、`libEGL`、`libgallium`），thread 模式和退回時才建 wgpu 的 instance（已決定的事項第 82 條） | `python3 scripts/test.py scenarios --window` 的 `pipe --window`（`automation_pipe::the_real_window_is_driven_the_same`）；退回的是 `gpu-fallback` |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

### 第 1 階段（2026-12-20，macOS 26、Apple M4）

**新的測試**：`browser` 的 `gpu_process::`（測試把自己再跑一次當 GPU process：真的 Viz 畫 frame 和 shared image、讀回像素、client 收到 `BeginFrame` 和還回來的像素、結束時 GPU process 自己以 0 結束；不是 Viz 的訊息、超過上限的 hit test、一啟動就結束的三種是 `GpuFailed`、當場 kill；client 的一端留著和放掉）；`shell` 的 `windowless::viz_in_a_gpu_process_draws_the_window`（`machopo --type=gpu`、點到網頁的元素、截圖的藍色正好是那個元素的像素數；給錯執行檔時啟動失敗；不給時沒有 GPU process）；`machopo` 的 `where_viz_runs`（開關的組合）；`protocol` 的 `boundary::what_viz_tells_the_browser_past_its_limits_isnt_read`、`what_the_browser_tells_a_gpu_process_is_its_message`、`viz::tests::the_longest_hit_test_list_is_as_long_as_its_bound`、`bounded::tests::bounded_shared_buffer_enforces_limits`；`browser` 的第三個 fuzzer `gpu_message`（`crates/browser/fuzz/fuzz_targets/gpu_message.rs`）和它的 harness `gpu_message_fuzz::`：GPU process 的另一端沒有東西（`GpuLauncher::Detached`，`GpuHost::deliver_from_gpu_process` 照通道讀的那樣解碼），harness 的測試是每一步做了它說的、Viz 失敗或壞訊息之後送的沒人收、照型別產生的訊息叫得出分頁的 sink（100 個 seed 有 59 個結束了分頁的 renderer）。

**mutation test**：41 條，抓到 40 條（spec 在 `mutants-stage1.toml`）。

| 弄壞的 | 抓到的測試 |
| --- | --- |
| `VizSender` 不留 client、invalidate 不放、送不出去的註冊不放；`FrameSinkClients` 不轉給 client；`ToGpu` 不帶 client | `gpu_process::`（`BeginFrame` 沒到、`Arc` 的計數） |
| hit test 的上限（建構、讀；從 GPU process 來的也是）、GPU 的字串不截、`BoundedSharedBuffer` 的上限（建構、讀） | `protocol` 的 `boundary::`、`bounded::`；`gpu_process::a_gpu_process_gone_or_bad_is_viz_failing` |
| GPU process：給 client 的和給 Browser 的目的地對調、通道結束時不叫 Viz 結束、給 Viz 的不轉 | `gpu_process::`（壞訊息、結束等不到、畫不出來） |
| `GpuHost`：結束時不關通道、當場 kill、不等、不 kill；失敗時等、不結束；Browser 自己關的算失敗、GPU process 的結束不算失敗；給 client 的、給 Browser 的丟掉 | `gpu_process::`（結束的時間、寫下的結束方式、`GpuFailed`）；「不 kill」的等到 GPU process 自己 90 秒後結束才失敗（94 秒） |
| `relay_to_viz` 不轉 | `renderer_process::` |
| `shell`：GPU process 不是用 `--type=gpu` 起的、`windowless` 和 `run` 不用給的執行檔、`--type=gpu` 不分派 | `windowless::viz_in_a_gpu_process_draws_the_window` |
| 開關：`--gpu-process` 和 `--single-process`、`--in-process-gpu` 一起收下、`--single-process` 不算 thread、視窗收下 `--gpu-process` | `where_viz_runs` |
| GPU process 的另一端沒有東西時：Viz 的訊息不給 client、交進來的不讀、壞訊息之後和 Viz 失敗之後留著、結束不說；通道讀到的不照目的地讀 | `gpu_message_fuzz::`；最後一條 `gpu_process::` |

- 沒抓到的一條：GPU process 收第二則 `INIT`（`take` 改成 `clone`）。Browser 只送一次，GPU process 信任 Browser；要測得有假的 Browser 拿著通道的另一端（`ipc` 成對建通道的方法各平台不同），記進 `docs/test-gaps.md` 的「只靠審查」。
- 沒排的：通道的設定（`gpu_channel::config` 的 `may_attach`、`peer_region_limit`）。放不進 region 的退回放在訊息裡，測試的訊息都小，只影響複製幾次；`MAX_COPY_OUTPUT_BYTES` 附近的截圖要 128 MiB 的輸出。`wgpu_renderer` 的輸出超過上限時不讀回（拿掉時讀回之後 `CopyOutputResult::new` 一樣給 `None`，只多花讀回的時間）。
- fuzzer 的入口把 `GpuChannelHost` 讀訊息的那一段分出來（通道的和交進來的共用），前面兩條的 `from` 跟著改了，那兩條（「失敗時等」「失敗時不結束」）重跑一次，都抓到。
- 測試因此補的：`rogue` 的 GPU process 原本在通道結束時自己結束，「不 kill」看不出來，改成一直留著；`viz_in_a_gpu_process_draws_the_window` 原本只跑情境，GPU process 被忽略時一樣過，加上給錯執行檔時啟動失敗、`gpu_process_id`。

**用 `--gpu-process` 跑**（`debug`，和 thread 的結果比）：

| 跑什麼 | 結果 |
| --- | --- |
| `python3 scripts/test.py scenarios --gpu-process` | 153 次，0 失敗（`gpu-crash` 在 GPU process 裡換新的 device） |
| `python3 scripts/test.py reftest --gpu-process` | 168 個，都和預期一樣 |
| `python3 scripts/test.py wpt --gpu-process css/css-transforms uievents pointerevents html/semantics/embedded-content/the-iframe-element` | 1,047 個測試、7,389 項；17 項非預期，都在 `the-iframe-element` 的 sandbox 的彈出視窗和下載（13 項非預期的通過、4 項逾時），同一個 build 用 thread 跑那個目錄也一樣（多一個逾時的 `iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html`）：和 GPU process 無關 |
| 手動：`machopo --remote-debugging-pipe --headless --gpu-process`，pipe 關掉 | GPU process 啟動、Viz 開始；machopo 結束時 GPU process 以 0 結束 |

**process 的邊界**：`python3 scripts/test.py boundary`（`ci`）84 個，1 個非預期：`canvases-past-the-regions-every-frame` 的 Browser 長了 141 MiB（預期 64 MiB 以內）。上一個 commit（`7398dde5`，這個階段之前）在 `../machopo-against` 編 `ci`、輪流各跑 3 次：上一個 commit 長 153、388、147 MiB，這個 branch 150、156、384 MiB，一樣失敗，不是這個階段造成的（引入它的這一份的量測是 28 到 34 MiB，之後的哪一個改動還沒找）。`python3 scripts/test.py browser fuzz`（各 5 分鐘，加了 `gpu_message` 之後）：`renderer_message` 162,271 次、`compromised_renderer` 127,339 次、`gpu_message` 380,321 次，沒有找到東西。

**檢查**：`cargo test --workspace` 8,667 個通過、0 失敗、2 個略過；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs、tla；`protocol_overview.py --check`；`sanity_boundary_test.py`。

### 第 2a 段（2026-12-20，macOS 26、Apple M4）

**新的測試**：`viz` 的 `sink_auth::`（7 個：sink 是 process 的才收；嵌入照 token 和撤銷的號碼，quad、hit test、等著的 surface 都查；退休的 sink 丟到 process 回 ack、ack 之後是壞訊息、epoch 0 不能放；process 的兩端都結束了才忘掉；退休的 sink 的嵌入跟著放掉、沒有的 sink 的嵌入不記；已撤銷的清單滿時給回來的 token 讓出位置；超過上限是壞訊息、只說一次）；`viz` 的 `thread::the_thread_takes_a_renderer_process_s_messages_as_it_was_let`（叫醒 thread 的那則和排在後面的都查）；`browser` 的 `render_process_host::tests::what_cant_be_right_is_refused_as_it_is_read`（IO thread 只做第一層）、`the_browser_numbers_what_it_tells_viz_a_process_s_sinks_may_embed`（Browser 編號、號碼用完時）；`renderer_process::` 的 worker-only 的測試加上 Viz 聽到 process 的兩端、別的都沒有；`gpu_message_fuzz::made_messages_name_the_tabs_renderer`（改名：Viz 的回報帶 process，100 個 seed 有 75 個結束了分頁的 renderer）；`protocol` 的 `boundary::` 加上三種理由、`FrameSinkFrom`、每種 `SinkGrant` 的來回。測試裡的假 Viz 也照 Viz 查：`browser` 的測試用 `checked_by_viz`（假的 Viz 本來就是自己的 thread，和 Viz 一樣），`shell` 的測試用 `CheckedByViz`（harness 自己 pump Viz，取訊息時同步查：多一條 thread 時 viz 和 host 兩條 channel 之間原本的先後變了，in-process 的兩個測試失敗）。

**mutation test**：49 條，第一輪沒抓到 3 條，補了測試之後都抓到（spec 在 `mutants-stage2a.toml`；最後 26 條用 `--keep-going` 一次跑完）。

| 弄壞的 | 抓到的測試 |
| --- | --- |
| Viz 的 sink：給的不記、退休時拒絕而不是丟、ack 別的時忘掉退休到底的、ack 之後還留著、epoch 0 照樣放、退休時留著它的嵌入、沒有的 sink 的嵌入也記 | `sink_auth::` |
| Viz 的嵌入：換 token 不撤銷舊的、給回來的還留在撤銷的清單、撤銷不留給路上的（一個、全部）、號碼不記（一個、全部）、frame 可以說聽到沒發生的撤銷、聽到了還放撤銷的、沒有嵌入的 sink 說聽到、任何 token 都放、撤銷的不放、hit test 和等著的 surface 不查、超過上限放行（一個、全部、之後的 frame） | `sink_auth::` |
| Viz 的拒絕：再說一次、之後還收、超過上限的授權再說一次；process 的兩端只等一則、永遠不忘 | `sink_auth::` |
| Viz 的 thread：叫醒的那則、排在後面的不查；拒絕不告訴 Browser；shared image 超過上限的回報帶 Browser 自己的 process | `thread::`、`viz` 的 `--lib` |
| Browser：local root 的 sink 不告訴 Viz；退休時自己還留著嵌入；號碼（換 token 不編、給回來也編、撤銷沒給的也編、全撤銷沒有的也編、號碼繞回）；不送 `HostGone`；renderer 的訊息當成 Browser 信任的轉給 Viz；說不通的也轉 | `render_process_host::` |
| Browser 的 IO thread 不送 `ChannelGone` | `renderer_process::`（worker-only 的那個） |
| Viz 的回報：Browser 自己的 process 也結束 renderer、理由換成別的；fuzzer 的 harness 丟掉 Viz 的回報 | `web_contents::tests::what_viz_tells…`、`gpu_message_fuzz::` |
| GPU process 的通道：renderer 的 shared image 當成 Browser 信任的寫出去、讀進來 | `protocol` 的 `boundary::` |
| headless（reftest、testharness 的 driver）不查 | `shell` 的 `site_per_process::`（87 秒） |

- 第一輪沒抓到的三條：
  - Viz 退休 sink 時不放掉它的嵌入：ack 時另外整理一次表，看不出來（舊的 `SinkAuth` 退休時是撤銷嵌入、ack 時整理；現在退休的 sink 的訊息在看嵌入之前就丟掉，整理變成重複的）。改成 Viz 只為 process 現有的 sink 記嵌入、拿掉 ack 時的整理，補 `what_a_sink_may_embed_goes_with_the_sink`（看表），多一條「沒有的 sink 的嵌入也記」。
  - 給回來的 token 不從撤銷的清單拿掉：`RetiredSet` 對同一個 key 再撤銷時換成新的號碼，所以只差在它佔著一格直到 ack，清單滿時守規矩的 process 會被當成超過上限；補 `a_token_let_again_gives_up_its_place_among_the_revoked`。
  - 被拒絕過的 process 超過上限的授權再告訴 Browser 一次：`past_the_revocations_kept_the_process_is_refused` 加上「只說一次」。

**用 `--gpu-process` 跑**（`debug`）：

| 跑什麼 | 結果 |
| --- | --- |
| `python3 scripts/test.py scenarios --gpu-process` | 153 次，0 失敗 |
| `python3 scripts/test.py reftest --gpu-process` | 168 個，都和預期一樣 |
| `python3 scripts/test.py wpt --gpu-process css/css-transforms uievents pointerevents html/semantics/embedded-content/the-iframe-element` | 1,047 個測試、7,389 項；17 項非預期，都在 `the-iframe-element` 的 sandbox 的彈出視窗和下載（15 項非預期的通過、2 項逾時），和第 1 階段記的是同一批 |

**不穩定的測試**：`shell` 的 `webdriver::frames_of_another_site_are_worked_in` 在整個 `webdriver::` 平行跑時失敗（點跨網站 iframe 裡的按鈕時回 `element not interactable`，「the element isn't in view」），連跑三次都是；單獨跑、`--test-threads=1` 都過，整個 `cargo test -p shell` 的三次兩次失敗。第 1 階段的 commit（`4053774d`）和這份 RFC 之前（`7398dde5`）用同樣的方式跑也失敗：不是這份 RFC 造成的，原因還沒查。比對時在另一個 worktree 共用這裡的 `target/` 編舊的 commit，回來之後這棵樹的 workspace 的 crate 被當成已經編好（path 的 crate 的 metadata 不含 checkout 的路徑，fingerprint 看修改時間），`touch` 原始碼重編才對；要比對舊的 commit 時用自己的 target 目錄（第 1 階段的 `../machopo-against` 就是）。

**檢查**：`cargo test -p protocol -p viz -p browser -p shell`：`protocol` 115 + 25 + 8 個（doctest）、`viz` 191 個、`browser` 348 + 455 個、`shell` 128 + 17 + 1,122 個，都通過，但上面那個不穩的 `webdriver::` 在最後一次失敗（1,121 個通過）；`cargo fmt --check`；`cargo clippy -p protocol -p viz -p browser -p shell --all-targets -- -D warnings`；`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、tla、docs；`protocol_overview.py --check`。整個 workspace 的檢查在 2c 做完時跑。

### 第 2b 段（2026-12-20，macOS 26、Apple M4）

**新的測試**：`protocol` 的 `frame_sink_channel::`（4 個：通道來之前送的等它、來了照順序送；號碼對不上時等、對上了照順序送，晚到的號碼不調低；要 region 的等通道來；通道結束之後不等、送的是 `Gone`）；`viz` 的 `viz_main::`（5 個，GPU process 的 IO thread 接 `ipc::local` 的通道：renderer 的訊息帶著它的 process 給 Viz；Browser 給的授權放進 Viz 的佇列之後數給 renderer，不給號碼的不數、Browser 放掉的 process 不再數；renderer 的 sink 的 client 從它的通道說；解不開的、說不通的告訴 Browser 是哪一種，通道結束時告訴 Viz；不讀的 renderer 告訴 Browser）；`compositor` 的 `proxy_main::what_viz_tells_a_sink_goes_to_the_local_root_that_draws_into_it`；`browser` 的 `renderer_process::a_renderers_ack_for_viz_goes_on_as_its_processs`、`site_per_process::a_renderer_process_tells_viz_the_epoch_it_acknowledged`（renderer process 收回 local root 之後，告訴 Viz 的 epoch 和告訴 Browser 的一樣）；`shell` 的 `automation_pipe::renderers_draw_by_their_own_channels_to_a_gpu_process`（`--gpu-process`：兩個 renderer process 的頁面和跨網站的 iframe 畫出來、導覽到另一個網站之後也畫出來，像素從截圖看）。改的：`render_process_host::the_browser_numbers_what_it_tells_viz_a_process_s_sinks_may_embed` 加上 Browser 數的號碼；`sink_auth::` 的 ack 改成 renderer 送的；`web_contents::tests::what_viz_tells_the_browser_goes_to_the_tab_whose_sink_it_names` 加上兩種新的理由；`protocol` 的 `boundary::` 加上 `RetiredAckFrom`、Viz 給 client 時帶 process。

**mutation test**：36 條，第一輪抓到 30 條、2 條要逾時才算抓到、沒抓到 4 條；補了測試之後只剩 3 條沒抓到（spec 在 `mutants-stage2b.toml`，用 `--keep-going` 一次跑完）。

| 弄壞的 | 抓到的測試 |
| --- | --- |
| renderer 的閘門：不看號碼就送（現在送的、等著的）、通道來了或號碼到了不送等著的、晚到的號碼把等的或有的調低、通道結束還留著等著的、結束之後送的照收、ack 當成 sink 的訊息送；等 region 的不叫醒（通道來了、不會來了） | `protocol` 的 `frame_sink_channel::` |
| GPU process 的 IO thread：不數、不給號碼的也數、Browser 放掉的 process 還留著它的通道、不留 renderer 的通道、renderer 的 sink 的 client 走 Browser 的通道、說不通的照轉、說不通的說成通道的、解不開的不說、不讀的不說、通道結束不告訴 Viz、ack 當成別的 process 的 | `viz` 的 `viz_main::` |
| Viz 收到 ack 不放 | `sink_auth::` |
| compositor thread：不記 local root 的 sink、Viz 說的交給隨便一個 local root、不交 | `compositor` 的 `proxy_main::` |
| Browser：號碼不數、不給號碼的也數；IO thread 不轉 renderer 給 Viz 的 ack | `render_process_host::`、`renderer_process::` |
| renderer：Viz 從它的通道說的 `BeginFrame` 變成 context lost、Viz 對 sink 說的不交給 compositor、聽不到 GPU process 有了幾號 | `shell` 的 `automation_pipe::renderers_draw_by_their_own_channels_to_a_gpu_process` |
| renderer 的 main thread 不把 ack 告訴 Viz | `browser` 的 `site_per_process::a_renderer_process_tells_viz_the_epoch_it_acknowledged` |

- 第一輪等 region 的兩條：測試等那個 thread 結束、不限時，弄壞之後卡到 `test.py` 的逾時（900 秒）才算抓到；改成最多等 30 秒之後重跑，33 秒抓到。
- 第一輪沒抓到、補了的：renderer 的 main thread 不把 ack 告訴 Viz。只有 Viz 的表會一直長，到上限（65,536 個）才是壞訊息；補 `a_renderer_process_tells_viz_the_epoch_it_acknowledged`（Viz 是 thread、renderer 是 process，ack 走控制通道、由 Browser 的 IO thread 轉；process 模式的那一段是同一個 `ack_retired`，換成直連的通道），37 秒抓到。
- 沒抓到的三條：
  - Browser 告訴 renderer 的號碼一律是 0、renderer 不理 Browser 給的號碼：只在 renderer 的訊息比授權先到 GPU process 時才錯，看不到。記進 `docs/test-gaps.md` 的「能補、還沒補的測試空缺」。
  - `ChildInit::gpu_process` 一律是 false：renderer 的 frame 改走控制通道，Browser 照轉，畫出來一樣。2c 拿掉轉送、GPU 是 process 時從控制通道送 frame 是壞訊息之後抓得到，到時重跑這一條。
- 沒排的：GPU process 先數號碼、再放進 Viz 的佇列（對調）：renderer 之後的訊息由同一個 IO thread 讀，handler 回傳之前讀不到，對調一樣。連上時預先給的 16 塊 region：沒有時 renderer 照 `peer_region_limit` 一塊一塊要，只差第一批 tile 多等一趟。compositor 在 local root 結束時從表裡拿掉它的 sink：proxy 也跟著拿掉，查得到 sink 也找不到 proxy。Viz 不放被拒絕過的 process 的 ack（`!auth.refused`）：那個 process 之後送的都丟掉、Browser 結束它，放不放看不出來。

**用 `--gpu-process` 跑**（`debug`）：

| 跑什麼 | 結果 |
| --- | --- |
| `python3 scripts/test.py scenarios --gpu-process` | 153 次，0 失敗 |
| `python3 scripts/test.py reftest --gpu-process` | 168 個，都和預期一樣 |
| `python3 scripts/test.py wpt --gpu-process css/css-transforms uievents pointerevents html/semantics/embedded-content/the-iframe-element` | 1,047 個測試、7,389 項；19 項非預期，都在 `the-iframe-element` 的 sandbox 的彈出視窗和下載（15 項非預期的通過、4 項逾時），比 2a 多的是第 1 階段在 thread 模式看過的那個逾時（`iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture.html`）；同一個 build 用 thread 跑那個目錄是同樣的 19 項：和 GPU process 無關 |

**不穩定的測試**：2a 記的 `shell` 的 `webdriver::frames_of_another_site_are_worked_in` 在整個 `cargo test -p shell` 裡又失敗一次（同樣的 `element not interactable`），單獨跑通過。

**檢查**：`cargo test -p protocol -p viz -p compositor -p renderer -p browser -p shell`：`protocol` 119 + 25 + 8 個（doctest）、`viz` 196 個、`compositor` 244 個、`renderer` 357 個、`browser` 348 + 457 個、`shell` 128 + 17 + 1,123 個，都通過，除了上面那個不穩的 `webdriver::`（1,122 個通過；cargo 在那裡停下，`viz` 和 doctest 另外跑）；`cargo fmt --check`；`cargo clippy -p protocol -p viz -p browser -p renderer -p compositor -p shell --all-targets -- -D warnings`；`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、tla、docs；`protocol_overview.py --check`。Browser 收 renderer 訊息的 fuzzer、process 邊界的壓力測試和整個 workspace 的檢查在 2c 做完時跑。

### 第 2c 段（2026-12-20，macOS 26、Apple M4）

**新的測試**：`browser` 的 `renderer_process::with_a_gpu_process_a_renderers_frames_to_the_browser_are_bad_messages`（真的 GPU process；renderer 從控制通道送 frame、送 ack 都是 `Channel`）、`renderer_process::a_renderer_with_no_channel_to_the_gpu_process_doesnt_start`（GPU process 已經結束時 renderer 不啟動，已經起來的 process 被結束）；第四個 fuzzer 的 harness `renderer_to_gpu_fuzz::`（3 個：一步一步的結果、照型別產生的訊息大多名字是給過的 sink、重放找到過的輸入）。改的：`protocol` 的 `boundary::what_the_browser_tells_a_gpu_process_is_its_message`，renderer 的訊息（`FrameSinkFrom`、`RetiredAckFrom`）不再過 Browser 和 GPU process 之間的通道。`viz` 多一個 `serve_gpu_channel`（GPU process 的 IO thread 那一側，任何平台）：`run_gpu_process` 和 `viz_main::` 的測試也用它，harness 在 `ipc::local` 上用。

**mutation test**：10 條，都抓到（spec 在 `mutants-stage2c.toml`）。

| 弄壞的 | 抓到的測試 |
| --- | --- |
| Browser：GPU 是 process 時照轉控制通道上的 frame；建不出直連通道也啟動 renderer；不啟動時不結束已經起來的 process | `browser` 的 `renderer_process::`（第一條要等測試的 30 秒，102 秒抓到） |
| Browser 告訴 renderer 它的 frame 走 Browser（`ChildInit::gpu_process` 一律是 false；2b 沒抓到的那條） | `shell` 的 `automation_pipe::renderers_draw_by_their_own_channels_to_a_gpu_process` |
| renderer 的訊息拿掉 process、當成 Browser 自己的過通道 | `protocol` 的 `boundary::` |
| fuzzer 的檢查：GPU process 的 IO thread 回報別的 process、renderer 的訊息當成 Browser 的或別的 process 的給 Viz、數給 renderer 的號碼多數；Viz 收下沒給過的 sink 的訊息 | `browser` 的 `renderer_to_gpu_fuzz::` |

- 沒測的：Browser 建出通道、但從控制通道交給 renderer 時送不出去（renderer 剛啟動就不在了）時不啟動。和建不出通道走同一條路，做不出那個時間點。

**fuzzer**：`python3 scripts/test.py browser fuzz --side-by-side`（四個同時、各一個 process、各 5 分鐘）：`renderer_message` 161,353 次、`compromised_renderer` 113,944 次、`gpu_message` 347,275 次、`renderer_to_gpu` 446,839 次（每秒約 1,500 次，走到 6,710 條邊），沒有找到東西。之前一輪 3 分鐘的也沒有。

**量測**（已決定的事項第 17 條）：情境、reftest、相關的 WPT 目錄（`css/css-transforms uievents pointerevents html/semantics/embedded-content/the-iframe-element`）和 process 邊界的壓力測試（`ci`，`test.py boundary` 加了 `--gpu-process`、`--in-process-gpu`），每輪 thread 模式（`--in-process-gpu`）和 process 模式（`--gpu-process`）接著跑，跑三輪；先編好，計時的不編（`--no-build`）。秒數是三輪的：

| 跑什麼 | thread 模式 | process 模式 | 結果 |
| --- | --- | --- | --- |
| `scenarios` | 27、26、26 | 24、24、24 | 兩種都是 153 次、0 失敗 |
| `reftest` | 10、9、9 | 8、8、7 | 兩種都是 168 個、都和預期一樣 |
| `wpt`（四個目錄） | 69、69、69 | 69、69、68 | 1,047 個測試、7,389 項；非預期 thread 19、17、17 項，process 17、17、17 項，都在 `the-iframe-element` 的 sandbox 的彈出視窗和下載（2b 記的那些；多的 2 項是那個時有時無的逾時） |
| `boundary`（84 個） | 494、492、494 | 492、495、492 | 各 1 個非預期，三輪一樣：thread 是 `canvases-past-the-regions-every-frame` 的 Browser 長了 139、141、157 MiB（第 1 階段查過，這個 RFC 之前就有）；process 是 `render-passes` 非預期的通過（預期 Browser 的記憶體超過，thread 模式長 1,383 MiB）。process 模式下兩個都是 Browser 長 0 MiB：Viz 的記憶體在 GPU process 裡，這個測試只算 Browser 的 process |

process 模式沒有比較慢（情境和 reftest 少一到三秒），沒有只在 process 模式出現的失敗。

**不穩定的測試**：`shell` 的 `webdriver::frames_of_another_site_are_worked_in` 在 `cargo test --workspace` 裡又失敗一次（同樣的 `element not interactable`），單獨跑通過。

**檢查**：`cargo test --workspace --no-fail-fast`：71 組、8,688 個通過，只有上面那個不穩的失敗（改到的 crate：`protocol` 119 + 25 + 8 個（doctest）、`viz` 196 個、`compositor` 244 個、`renderer` 357 個、`browser` 348 + 462 個、`shell` 128 + 17 + 1,123 個）；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、tla、docs；`protocol_overview.py --check`；`scripts/fuzz_runner_test.py`、`scripts/boundary/boundary_test.py`；`python3 scripts/test.py boundary --explore 20`：20 個新的 seed，0 非預期；`--gpu-process` 的情境、reftest、WPT 和整套 `boundary` 是上面量測的那幾輪。

### 第 3 階段的原型 A（2026-12-20，macOS 26、Apple M4、60 Hz 的螢幕）

原型的程式和怎麼重跑在 `prototype/README.md`，結論在 `details.md` 的「macOS 的交畫面」。都是 `ci` 的 build；thread 模式是 `--in-process-gpu`，process 模式是 `--gpu-process`。

**建起來**：GPU process 建 `CAContext` 34 到 39 ms（每次啟動一次，在第一個 frame 之前）；Browser 建 `CALayerHost`、掛上 95 到 146 µs。

**手動確認**（使用者看）：process 模式的視窗畫面對：瀏覽器的 UI、網頁的內容、方向、Retina 的 scale，顏色看起來和 thread 模式一樣（沒有逐像素比）。用滑鼠拖視窗的右下角改大小，兩種模式看不出差別。第一次的 build 整片是 Browser 的 view 的底色：GPU process 的 thread 沒有 run loop，Core Animation 的隱含 transaction 一直沒送出去；每次改 layer 和 present 之後 `CATransaction::flush()` 就好了。

**VSync 的 tick 到 Viz**（µs，每 60 個 tick 一組；process 模式多兩次 thread 的喚醒和兩次 process 的切換）：

| | thread 模式 | process 模式 |
| --- | --- | --- |
| 螢幕亮著（60 Hz；使用者開的視窗，thread 模式 2 次、process 模式 4 次） | p50 12 到 25、p99 23 到 65；最大 117，啟動時有一次 1,413 | p50 42 到 97、p99 56 到 142、最大 331 |
| 螢幕關著（只有每秒 10 次的心跳） | p50 19 到 21、p99 32 到 40、最大 43 | p50 64 到 73、p99 98 到 113、最大 140 |

**改大小**（`prototype/drive_resize.py`：從 automation pipe 用 `Browser.setWindowBounds` 把視窗從 800×600 分 40 步拉到 1400×1000 再縮回來，每步隔 16 ms，3 輪、243 個大小；從視窗變成新的大小算起，ms；兩種模式各跑 3 次）：

| | thread 模式 | process 模式 |
| --- | --- | --- |
| 到 presenter 收到新的大小，p50 | 2.9、2.4、8.5 | 3.3、9.6、10.1 |
| 到那個大小的 frame present，p50 | 13.5、13.0、24.4 | 19.5、25.3、26.1 |
| 同上，p90 | 24.9、28.1、28.8 | 32.3、29.4、30.1 |
| 同上，最大 | 35.3、35.0、35.0 | 40.4、34.8、35.0 |

每個大小都畫出了那個大小的 frame（process 模式每次有 2 個沒有的是啟動時的第一個大小：GPU process 在視窗說它的大小之前就畫了）。p50 隨每步和 VSync 的相位漂移，兩種模式的範圍重疊；最大都是兩個 frame 左右。沒有用 fence。

**動畫**（`prototype/anim_cpu.py`：`prototype/anim.html` 的 `requestAnimationFrame` 動畫跑 20 秒，兩種模式各 2 次）：

| | thread 模式 | process 模式 |
| --- | --- | --- |
| CPU（一個核心的 %） | Browser 34.7、30.4；renderer 11.2、10.8；共 45.9、41.2 | Browser 2.3、2.3；GPU process 31.3、31.4；renderer 10.4、10.4；共 44.0、44.1 |
| present 的間隔（每 120 個一組） | p50 16.64 到 16.67 ms、最大 18.3 ms、超過 25 ms 的 0 個 | p50 16.65 到 16.68 ms、最大 18.3 ms、超過 25 ms 的 0 個 |

**沒量的**：frame 從 present 到上螢幕多久（要錄螢幕）；GPU 的用量；120 Hz 的螢幕；視窗搬到 scale 不同的螢幕（原型不處理 scale 的改變）；sandbox 裡要放行什麼（第 4 階段）。

### 第 3a 段（2026-12-20，macOS 26、Apple M4）

**新的測試**：`viz_platform` 的 `macos::remote_layer::` 5 個（在測試的 thread 上，沒有 `NSApplication`、不是主執行緒）：`this_macos_has_the_private_api`；`a_context_shows_a_layer_set_up_for_the_window_and_lets_go_of_it`（context 的號碼不是 0、context 顯示的是這個 layer、大小是像素除以 scale、`contentsScale`、gravity、actions、底色；換底色和拿下 layer 當場 flush，新的大小不當場 flush）；`the_layer_takes_a_new_size_and_scale_with_the_frame_drawn_at_them`（真的 Metal device：`resize` 之後 layer 不變，畫出那個大小的 frame 之後才變；只換 scale 也重設；不是 scale 的值不收；每個 frame flush 一次；底色只送一次）；`the_window_hosts_the_context_last_named`（翻轉的 layer 才行；同一個號碼不換 `CALayerHost`、新的號碼換掉舊的、結束時拿掉）；`the_window_half_needs_an_appkit_view_on_the_main_thread`。`flush()` 在測試時數次數，測試照它看每一種改動有沒有送出。`viz` 的 `thread::tests::a_resize_reaches_the_renderer_with_the_windows_scale`、`drawing_tests::a_presenter_is_told_the_windows_scale_with_its_size`。`browser` 的 `gpu_host::tests::the_window_is_drawn_where_viz_last_said`；`web_contents` 的 `viz_host_event` 的測試和 `gpu_message_fuzz::an_inputs_steps_are_taken` 多了 `CaLayerParams`（任何號碼都收下）。`shell` 的 `windowless::viz_is_told_the_windows_own_scale_with_the_outputs_size`（Browser 送給 Viz 的 `Resize` 帶視窗的 scale，不是排版的；只換視窗的 scale 時下一個 `BeginFrame` 送一次，之後不再送）、`windowless::a_gpu_process_says_where_it_draws_the_window`（只在 macOS：真的 GPU process 拿 `GpuOutput::Window`，Browser 收到不是 0 的號碼）；`where_viz_runs` 改成查得到私有的 API 時有平台視窗也行。

**做的時候改的設計**：`Resize` 帶的 scale 是視窗的（一個點幾個像素），不是排版的 device scale factor，原本的第 30 條沒有分（真視窗的情境用 `--scale 1`，Retina 上會放大兩倍）；GPU process 的 log 看得到情境的視窗是 `size=2048×1536 scale=2.0`。layer 的大小和 scale 跟著那個大小的 frame 在 present 之後送，不在收到 `Resize` 時（第 29 條改了，理由寫在那裡）；設定 swapchain 之後也不另外 flush，和第一個 frame 一起送。

**flush 要多久**（第 29 條要量的；1600×1200、scale 2，臨時的測試、量完拿掉，跑 3 次）：

| | p50 | p90 | 最大 |
| --- | --- | --- | --- |
| 沒有改動時（2,000 次） | 0.13 µs | 0.17 µs | 0.25 到 0.54 µs |
| present 之後、layer 沒改（300 個 frame） | 1.1 到 1.2 µs | 1.5 到 1.6 µs | 2.3 到 3.1 µs |
| 換了大小的 frame（100 個） | 18.8 到 19.0 µs | 20.5 到 21.9 µs | 31 到 32 µs |

present 之後即使 layer 沒改也有東西要送（比沒有改動時慢約 9 倍），所以 present 之後的 flush 留著。

**mutation test**：28 條，都抓到（spec 在 `mutants-stage3a.toml`）。

| 弄壞的 | 抓到的測試 |
| --- | --- |
| layer 的點是像素乘 scale；新的大小不改 `contentsScale`；gravity 當成翻轉的宿主的（下面找到的 bug）；context 留著 layer | `viz_platform` 的 `macos::remote_layer::` |
| 建 context、換底色、拿下 layer、present 之後不 flush（四條各一）；沒有改的底色也送 | 同上（數 `flush()`） |
| 收到新的大小當場改 layer；永遠不改；只換 scale 不重設；任何 scale 都收 | 同上 |
| Browser 那一半：沒翻轉的 layer 也收；同一個號碼再換一次；舊的 `CALayerHost` 不拿掉；結束時不拿掉；指向別的號碼 | 同上 |
| `WgpuRenderer` 給 presenter 它原來的 scale；Viz 的 thread 丟掉 scale | `viz` 的兩個新測試 |
| GPU process 不告訴 Browser 號碼 | `shell` 的 `windowless::a_gpu_process_says_where_it_draws_the_window`（等 30 秒逾時，41 秒抓到） |
| Browser 不記號碼；`viz_host_event` 不轉 | `browser` 的 `gpu_host::`、`web_contents::` |
| Browser 送排版的 scale；只換視窗的 scale 時不送；一直重送 | `shell` 的 `windowless::viz_is_told_the_windows_own_scale_with_the_outputs_size` |
| 有平台視窗、私有的 API 不在也起 GPU process；不查私有的 API | `shell` 的 `where_viz_runs` |

- 沒測的：`flush()` 裡真的呼叫 `CATransaction::flush()`（拿掉時測試數到的次數一樣，視窗只剩底色），和 `window.rs` 收到號碼掛上 `CALayerHost`、換底色：都是畫面有沒有上螢幕，靠人看（`docs/test-gaps.md`）。私有的 API 少了一個時的錯誤：這台 macOS 都有，做不出來，只測了「查不到時」那條路（`gpu_executable` 的參數）。

**真視窗的情境**：`python3 scripts/test.py scenarios --window --gpu-process`：116 個，103 個過、13 個沒過（`caret-editing-host`、`caret-inactive`、`demo-input`、`focus-ring`、`form-validation`、`fullscreen`、`mouse`、`oopif-focus-and-tab`、`selection`、`svg`、`text-editing`、`todomvc-app-js`、`todomvc-app-wasm`），都是等 focus 等不到；pipe 的視窗測試過。跑的時候螢幕是鎖著的（`CGSSessionScreenIsLocked`），視窗當不了 key window：`focus-ring` 用 thread 模式跑也一樣沒過，不是 process 模式的問題。螢幕解鎖後用 process 模式重跑這 13 個（篩選字多帶到 `page-selection-and-contenteditable`）：14 個都過。

**手動確認**（使用者看）：`machopo --gpu-process` 的視窗畫得出瀏覽器的 UI 和網頁的內容，貼齊左上角，Retina 上不糊。用滑鼠拖右下角改大小，使用者覺得 process 模式比 thread 模式「陡」。兩種模式各錄了一段（60 fps，手拖），一格一格量放大時網頁內容的右緣落後視窗的右緣多少（縮小時內容被視窗裁掉，看不出落後）：

| | thread 模式 | process 模式 |
| --- | --- | --- |
| 視窗在長的格數 | 62 | 38 |
| 那一格視窗長了多少，p50、p90 | 26、40 px | 40、82 px |
| 內容落後的像素，p50、p90、最大 | 42、82、110 px | 82、152、254 px |
| 落後幾格（落後的像素除以那一格視窗長的），p50、p90 | 2.1、3.3 | 2.2、4.0 |

落後的格數差不多，process 那段拖得快，所以落後的像素多。這兩段裡內容離視窗左上角的距離每一格都一樣，但只是剛好：

**找到的 bug**：使用者再錄的兩段（同一個視窗、手拖、60 fps）裡 process 模式的內容在改大小時明顯上下抖。一格一格量網頁頂端的藍色帶子離視窗上緣多遠：process 模式 414 格有 60 格不在原位，往上最多 80 px、往下最多 22 px，左緣每一格都不動；thread 模式 438 格全在原位。原因是 layer 的 gravity：Core Animation 照 layer 自己那棵樹決定 gravity 的上下，GPU process 的 layer 是 context 的根、沒有翻轉，Browser 那邊宿主的翻轉不算；實作時當成翻轉的、用了 `kCAGravityBottomLeft`，實際貼在左下。drawable 和 transaction 分開到 window server，layer 的大小和畫好的 frame 沒有同時上螢幕的那一兩格，舊的 frame 就被貼到 layer 的下緣：放大時往下、縮小時往上。原型照 layer 自己的 `contentsAreFlipped()` 取，沒有這個問題。改成和原型、thread 模式一樣讀 `contentsAreFlipped()`，測試改成看 `kCAGravityTopLeft`，mutation 改成「gravity 當成翻轉的宿主的」，抓到。改了之後使用者再拖：不抖了。單元測試和情境的截圖都看不出來，只有螢幕上看得到（`docs/test-gaps.md` 的那一列加了「內容的上緣不上下跳」）。

p90 多的不到一格可能是 VSync 用 GPU process 自己的計時器、和螢幕的相位沒有對齊；3b 轉送螢幕的 VSync 之後，用腳本以同樣的速度改大小再比一次。換系統的深淺色時，快速拉大視窗露出的底色跟著換成新的工具列顏色（使用者看）。

**檢查**：`cargo test -p viz_platform`（32 個）、`-p protocol`、`-p viz`、`-p browser`、`-p shell --lib`（128 個）、`-p shell --bin machopo where_viz_runs`、`-p shell --test it -- windowless:: browser_view::`（108 個），都通過；`cargo fmt --check`；這幾個 crate 的 `cargo clippy --all-targets -- -D warnings`；`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、tla、docs；`protocol_overview.py --check`。gravity 改了之後重跑 `cargo test -p viz_platform --lib macos::`、`viz_platform` 的 clippy 和 `cargo fmt --check`。整個 workspace 的測試和 clippy 在第 3 階段做完（3b）時跑。

### 第 3b 段（2026-12-20，macOS 26、Apple M4、60 Hz 的螢幕）

**新的測試**：`viz_platform` 的 `vsync::tests::a_forwarded_source_tells_only_a_change_and_gives_the_ticks_it_is_sent`（GPU process 那一端的來源：開關只在改變時告訴 Browser，拍子從 channel 來，沒有自己的計時）、`a_software_source_forwards_nothing`（計時器不能轉送）；`macos::vsync::tests::a_tick_goes_where_it_is_forwarded_once_it_is`（display link 的一拍：沒設轉送時進 Viz 讀的 channel、滿了丟掉照樣跑；設了之後只送到轉送的地方；兩邊都不收時告訴 display link 的 thread）。`ipc` 的 `time_ticks::a_reading_moves_by_a_duration` 多了往回減。`viz` 的 `viz_main::tests::a_tick_of_the_browsers_display_is_on_this_processs_clock`（共用時鐘上的時間換成 GPU process 的 `Instant`；比 GPU process 讀的時鐘晚的當成現在；間隔夾到螢幕有的範圍）、`the_browsers_display_ticks_go_to_vizs_vsync`（拍子由 IO thread 交給 Viz 的 VSync、不進 Viz 的佇列；滿了丟掉、通道照樣跑；Viz 自己計時時收到的也不算錯）。`browser` 的 `gpu_host::tests::a_ticks_time_goes_on_the_clock_every_process_reads`、`with_no_display_ticking_viz_its_vsync_is_nothing_to_do`；`gpu_process::a_gpu_process_is_ticked_by_the_browsers_display`（真的 GPU process、假的螢幕：client 要 `BeginFrame` 時 Viz 說要 tick、Browser 開螢幕的 VSync；轉送的一拍在 GPU process 裡是一個 `BeginFrame`、間隔是螢幕的 8.333 ms 不是 60 Hz；不要時說不要、Browser 關；結束時先停螢幕的 VSync，之後轉送說 GPU process 不在了）、`a_gpu_process_ticks_itself_by_a_display_that_cant_forward`（不能轉送的來源 Browser 不留，GPU process 用自己的 60 Hz）；`a_gpu_process_gone_or_bad_is_viz_failing` 多看了 Viz 失敗時螢幕的 VSync 停了。`web_contents` 的 `viz_host_event` 的測試和 `gpu_message_fuzz::an_inputs_steps_are_taken` 多了 `NeedsVSync`；`protocol` 的 `boundary::` 多了 `VSyncTick`。

**做的時候定的細節**：
- Browser 在 GPU process 的第一則訊息裡說它轉不轉送（`GpuInit::forwarded_vsync`），GPU process 照它選 VSync：轉送的（`viz_platform::ForwardedVSyncSource`）或自己的 60 Hz 計時器。沒有平台視窗、macOS 13 以下（display link 建不出來，是計時器）都是後者。
- 轉送是 `VSyncSource` 的方法（`forward_ticks`）：有自己 thread 的來源（display link）設了之後每一拍都送到那裡，被遮住時每 0.1 秒的心跳也是；計時器的來源由 Viz 輪詢，不能轉送，Browser 不留它。轉送的地方在第一次開之前設好、之後不換，display link 的 thread 每拍讀它不用鎖（`OnceLock`）。
- 寫進通道不等（`VizSender::send_vsync`，`Link` 任何 thread 都能送）；GPU process 的 IO thread 把拍子放進 4 格的 channel（和 display link 給 thread 模式的一樣），滿了丟掉（Viz 只拿最新的）。
- Viz 要不要 tick（`VizHostMsg::NeedsVSync`）和 `CaLayerParams` 一樣由 Browser 的 UI thread 處理（`GpuHostEvent`）：只在 Viz 開始、不再需要 `BeginFrame` 時有一則，不是每個 frame。
- Viz 不在了（結束、失敗）時 Browser 放掉螢幕的 VSync（等它的 thread 結束）；GPU process 正在結束的期間轉送到關掉的通道，只得到「不在了」。
- `docs/architecture.md`、`docs/limitations.md`、`crates/viz_platform/README.md`、`crates/shell/README.md` 照現在的行為改了（`shell` 的 README 在 3a 漏改：還寫著有平台視窗時 `--gpu-process` 以 2 結束）。

**mutation test**：23 條，都抓到（spec 在 `mutants-stage3b.toml`）。

| 弄壞的 | 抓到的測試 |
| --- | --- |
| GPU process 那一端的來源每次設都告訴 Browser、什麼都不告訴、沒有 receiver；計時器說它能轉送 | `viz_platform` 的 `vsync::` |
| display link 的一拍轉送了還進 Viz 的 channel（兩種寫法）；channel 滿了當成沒人收 | `viz_platform` 的 `macos::vsync::` |
| display link 設了轉送也不轉送（拍子留在沒人讀的 channel） | `test.py scenarios --window --gpu-process backgrounds`（GPU process 沒有 tick、畫不出 frame，21 秒抓到） |
| 共用時鐘往回減變成往前加 | `ipc` 的 `time_ticks::` |
| GPU process 的 IO thread 不把拍子交給 Viz；拍子的時間當成現在；間隔不夾 | `viz` 的 `viz_main::` |
| Browser 轉送時 GPU process 照樣自己計時；沒有轉送也等轉送；Viz 一直說要 tick；拍子送到 Viz 的佇列的目的地 | `browser` 的 `gpu_process::`（等 30 秒逾時的 36 到 50 秒抓到） |
| Browser 不照 Viz 說的開關；Viz 不在了不停螢幕的 VSync；告訴 GPU process 不轉送；不能轉送的來源也留著；GPU process 不在了轉送還說收下 | `browser` 的 `gpu_process::` |
| 拍子的時間當成共用時鐘的現在 | `browser` 的 `gpu_host::` |
| `viz_host_event` 把開關反過來 | `browser` 的 `web_contents::` |

- 第一輪漏了一條：`shutdown` 一開始先放掉螢幕的 VSync。拿掉也一樣：`shutdown` 最後的 `viz_gone` 也放掉它，中間轉送到關掉的通道只會得到「不在了」。改成只在 `viz_gone` 放，這條從 spec 拿掉，其他的用 `--only` 重跑。
- 沒測的：`window.rs` 把視窗的 VSync 交給 `gpu_process_launcher`（不交時 GPU process 用自己的 60 Hz，在 60 Hz 的螢幕上一樣，`docs/test-gaps.md`）。

**真視窗的情境**：`python3 scripts/test.py scenarios --window --gpu-process`（螢幕解鎖著）：116 個都過，pipe 的視窗測試也過。每個情境的 log 都有 `Viz's VSync forwarded_vsync=true` 和 Browser 的 `CADisplayLink` 的第一個 callback。螢幕鎖著時用 process 模式跑一個（`backgrounds`）也過：display link 不送，被遮住時的心跳（每 0.1 秒）照樣轉送；同一個用 thread 模式跑畫不出 frame（3a 記的，鎖著的螢幕上真視窗的情境本來就不準）。

**量測**（都是 `ci` 的 build，60 Hz 的螢幕；thread 模式是 `--in-process-gpu`，process 模式是 `--gpu-process`；臨時加的 log 和原型的一樣，量完拿掉）：

改大小（原型的 `prototype/drive_resize.py`：用 `Browser.setWindowBounds` 從 800×600 分 40 步拉到 1400×1000 再縮回來，每步隔 16 ms，3 輪、243 個大小；從視窗變成新的大小算起，ms；兩種模式輪流各跑 3 次）：

| | thread 模式 | process 模式 |
| --- | --- | --- |
| 到 presenter 收到新的大小，p50 | 8.6、9.5、9.4 | 8.4、9.2、10.3 |
| 到那個大小的 frame present，p50 | 24.5、25.3、25.2 | 24.2、25.0、26.1 |
| 同上，p90 | 29.0、29.4、29.3 | 28.8、29.2、34.0 |
| 同上，最大 | 37.9、35.1、37.3 | 35.0、37.9、47.1 |

每個大小都畫出了那個大小的 frame（process 模式每次有 2 個沒有的，和原型一樣是啟動時的 2048×1536：GPU process 在視窗說它的大小之前就畫了）。用同樣的速度改大小，兩種模式除了 process 模式的第三次（p90 多一格）都在同一個範圍；3a 手拖時 p90 多的不到一格，這裡沒有一直多。

VSync 的一拍從 display link 的 callback 到 Viz 的 thread（µs，每 60 拍一組；process 模式多經過一條 process 之間的通道和 GPU process 的 IO thread；動畫時的在下一個表）：

| | thread 模式 | process 模式 |
| --- | --- | --- |
| 改大小時（3 次） | p50 24 到 31、p99 29 到 54、最大 99 | p50 41 到 69、p99 52 到 87、最大 121 |

和原型量的一樣多約 20 到 40 µs（60 Hz 一個 frame 的 0.2%）。

動畫（原型的 `prototype/anim.html` 跑 20 秒，另外每 0.25 秒讀一次 `ioreg` 的 `IOAccelerator` 的 `Device Utilization %`，是整台機器的 GPU；兩種模式輪流各 4 次：第 1、2 次的 CPU 數字沒存下來，第 3、4 次跑到一半螢幕鎖了、沒有畫，不算）：

| | thread 模式 | process 模式 |
| --- | --- | --- |
| CPU（一個核心的 %，第 5、6 次） | Browser 23.1、23.1；renderer 7.5、7.5；共 30.6、30.6 | Browser 1.6、1.6；GPU process 21.2、21.1；renderer 7.2、7.1；共 30.1、29.8 |
| GPU 的用量（平均；第 1、2、5、6 次） | 18.8%、19.6%、19.8%、19.7% | 18.9%、18.7%、19.1%、19.2% |
| present 的間隔（每 120 個一組） | p50 16.66 到 16.73 ms；超過 25 ms 的 1 個（30.3 ms，第 2 次），其他最大 20.5 ms | p50 16.66 到 16.73 ms；超過 25 ms 的 2 個（90.2、29.1 ms，都在第 2 次），第 5、6 次最大 18.2 ms |
| VSync 的一拍到 Viz（µs，同上的 4 次） | p50 20 到 25、p99 28 到 44、最大 213 | p50 43 到 57、p99 65 到 150、最大 3,227（一次） |

CPU 的總量和 GPU 的用量兩種模式一樣（GPU 的用量原型沒量），畫圖用的 CPU 從 Browser 移到 GPU process。90 ms 的那一次只出現一次，原因沒查。

沒量的：frame 從 present 到上螢幕多久（要錄螢幕）；120 Hz 的螢幕、視窗搬到 scale 不同的螢幕（這台只有一個 60 Hz 的螢幕）。

螢幕鎖著時另外看到：同一個動畫，process 模式的 GPU process 還在畫（GPU process 3.6%、GPU 2%；20 多秒 present 不到 360 次，應該是被遮住時每 0.1 秒的心跳），thread 模式沒有 present（Browser 2.1%、GPU 0%）。鎖著時視窗還算看得見、`requestAnimationFrame` 照跑（`docs/limitations.md` 的被擋住的視窗）；thread 模式為什麼沒畫（應該是拿不到 drawable）、GPU process 為什麼畫得出來，沒查。

**手動確認**（使用者看）：`machopo --gpu-process` 的視窗（`about:demo`）和原型的 `anim.html`：畫面、改大小、捲動和動畫、換深淺色都沒有問題（`docs/test-gaps.md` 的兩列寫了看什麼）。兩次的 log 都是 `forwarded_vsync=true`，載入頁面時 Browser 的 `CADisplayLink` 開始送；關掉時 renderer 和 GPU process 都以 0 結束、沒有被 kill。

**不穩定的測試**（都是之前的 RFC 記過、只在整個 workspace 一起跑時出現的，原因都沒查）：
- `ipc` 的 `inherited_pipe::children_started_at_once_each_have_their_own_ends_alone`：第一次的 `cargo test --workspace` 停在它（寫給 child 時 `BrokenPipe`，child 已經不在了；RFC 0162、0178、0186、0189 記過，也有過 child 以 9 結束，是它 60 秒的保險）。單獨重跑 20 次都過；這段的 `ipc` 只加了 `TimeTicks::checked_sub`。
- `shell` 的 `webdriver::frames_of_another_site_are_worked_in`：`--no-fail-fast` 重跑時沒過（`element not interactable`、元素不在畫面裡；RFC 0193 等十份記過，跨 process 的 iframe 的時序）。單獨重跑 3 次過了 2 次；這些測試的 Viz 是 thread，這段沒改那條路。

**檢查**：`cargo test --workspace --no-fail-fast`：71 個 suite，8,707 個過、1 個沒過（上面的 `webdriver::`），2 個 ignored；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`（測試裡的 `Display::new` 回傳的不是 `Self`，改名）；`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、tla、docs；`protocol_overview.py --check`。改了 `shutdown` 之後重跑 `cargo test -p browser --test it gpu_process::` 和 `--lib gpu_host::`。`python3 scripts/test.py browser fuzz --side-by-side`（四個同時、各一個 process、各 5 分鐘，沒有失敗）：`renderer_message` 166,505 次、`compromised_renderer` 85,552 次、`gpu_message` 349,071 次（走到 6,146 條邊）、`renderer_to_gpu` 435,262 次。

### 第 4 階段（2026-12-20，macOS 26、Apple M4）

**定這個階段的事時量的**：

- **Metal 的 shader 快取**（`README.md` 的已決定的事項第 35 條）：machopo 不是 app bundle，Metal 把它的快取寫在 `DARWIN_USER_CACHE_DIR` 的 `com.apple.metal/` 底下，使用者所有不在 bundle 裡的程式共用（跑一次 `cargo test -p browser --test it gpu_process::` 之後那裡的 `functions.list`、`libraries.list` 改了）。`gpu_process::viz_in_a_gpu_process_draws_a_clients_frames`（debug build，GPU process 啟動、建 device、畫出 client 的 frame）用 `sandbox-exec` 擋掉 `com.apple.metal` 和 `com.apple.metalfe` 的讀寫：2.55、2.57、2.57、2.57、2.59、2.58、2.59、2.59、2.59 秒；不擋 2.42、2.43、2.43、2.44、2.44 秒；只擋一個不相干的目錄（`sandbox-exec` 本身的對照）2.41、2.44、2.44、2.45 秒。擋掉時每次 GPU process 啟動多約 150 ms，現在編的是 Viz 自己的 shader（畫 quad 的一個、filter 的兩個，pipeline 照格式和混色各一）。開視窗時會不會延後第一個畫面沒量。

### 第 4a 段（2026-12-20，macOS 26、Apple M4）

**`sunaba`**（`603211c`，0.1.2，2026-12-20 發的）：probe 加 `iokit CLASS [TYPE]`，打開那個 class 的第一個服務的 user client（沒給 type 是 0）、馬上關掉，印出 `ok 0` 或 IOKit 的回傳碼。版本升到 0.1.2（也帶上 0.1.1 之後還沒發的 `c1e77cb`，Linux 的）。README、`docs/soundness.md`（`macos/probe.rs` 那一列、測試檢查什麼）、`docs/testing.md`（沒有試法的那一列拿掉 IOKit）跟著改。

**新的測試**：

- `sunaba` 的 `macos::an_iokit_user_client_is_opened_only_of_a_class_the_profile_allows`：沒有 sandbox 時 `IOSurfaceRoot` 和 `IOPMrootDomain` 都開得了；`(deny default)` 時被拒；放行 `IOSurfaceRootUserClient` 時只開得了它；type 交到了服務（type 1 是 unsupported）；沒有那個 class 的服務在 sandbox 裡外都是找不到。
- machopo 的 `renderer_sandbox_macos::a_renderer_opens_no_iokit_user_client`：系統字型和內建字型的 renderer 開 `IOSurfaceRoot`、`IOHIDDevice`、`IOPMrootDomain` 都被拒。

**做的時候定的細節**：

- 回傳碼照 probe 現有的格式印成 `error N`，`IOReturn` 當有號數（被 sandbox 拒的 `kIOReturnNotPermitted` 是 -536870174）。找不到服務是 `kIOReturnNotFound`，在 sandbox 裡外一樣：照 class 找服務不受 `(deny default)` 擋。
- type 可以給：同一個服務的不同 type 是不同的 user client（這台的 GPU 加速器 `IOAccelerator` 開得了的是 5 和 7，0 是 unsupported）。sandbox 在服務決定了 user client 的 class 之後才問：type 不對的連 sandbox 都不問（`(deny default)` 下開 `IOAccelerator` 的 0 回的也是 unsupported），所以測試要用開得了的 type。
- `IOHIDSystem` 在這台不在（找不到），輸入裝置用 `IOHIDDevice`（`IOHIDLibUserClient`），沒有 sandbox 時開得了。

**Mutation test**（`mutants-stage4a.toml`，6 個，`test.py mutate --keep-going`）：

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| type 沒交給服務 | `sunaba` 的 `macos::an_iokit_` |
| 被拒的說成開了 | 同上 |
| 沒有服務的說成開了 | 同上 |
| 沒有服務的說成被拒 | 同上 |
| renderer 的 profile 放行 IOKit | `renderer_sandbox_macos::a_renderer_opens_no_iokit_user_client` |
| renderer 的 profile 放行輸入裝置的 user client | 同上 |

**檢查**：`sunaba` 在 macOS 上：`cargo test`、`cargo test --no-default-features`、clippy（帶和不帶預設的 feature，`-D warnings`）、`cargo fmt --check`、`sanity.py` 的 unsafe、tests、numerics；push 之後它的 CI 在 Linux、macOS、Windows 上都過（GitHub 的 macOS runner 上新的測試也過）；`cargo publish --dry-run`。發版之前 machopo 用上一層的 `.cargo/config.toml` 的 `[patch.crates-io]` 指到 checkout 試；發版之後拿掉，`Cargo.lock` 只改 `sunaba` 那一筆（`cargo update -p sunaba` 會順帶換掉幾個 crate 的 `windows-sys`，和這次無關，所以手改、`cargo metadata --locked` 確認），fuzz 的 lockfile 照上次升版的做法不動：`cargo test --locked -p shell --test it renderer_sandbox` 13 個、`cargo test --locked -p ipc` 全過，`cargo clippy -p shell -p ipc --all-targets -- -D warnings`、`cargo fmt --check`。

### 第 4b 段（2026-12-21，macOS 26、Apple M4）

**量 profile 要放行的**：先用 `(allow (with report) default)` 讓 GPU process 照常跑，系統的 log 記下它用到的每一項（`/usr/bin/log stream` 的 `sender == "Sandbox"`，只算 GPU process 的 pid：renderer 的拒絕也記在 `machopo` 的名下）：`shell` 的三個 GPU process 的測試、`test.py scenarios --gpu-process`（153 個都過）和 `--window --gpu-process`（螢幕鎖著，要焦點的 13 個照常失敗，其餘都過），共 273 個 GPU process。再換成 `(deny default)`，照被擋下的一條一條加，每一條對照 Chromium 的 `gpu.sb`、`common.sb`（report 模式漏報 XPC 的服務，例如 `MTLCompilerService`，只有擋下時看得到）。

用到、放行的：

- IOKit：`AGXDeviceUserClient`（寫成 `(iokit-connection "IOAccelerator")`，各家 GPU 的驅動都在這一族；這台開的是 type 5 和 7）、`IOSurfaceRootUserClient`。
- Mach 服務：Core Animation 的 render server 和 `windowserver.active`（開視窗的才用）、`MTLCompilerService`（XPC，快取裡沒有的 shader 才用；擋掉時建 device 失敗，「Parent device is lost」）、`opendirectoryd.libinfo`（CoreFoundation 找 home 目錄）、`bsd.dirhelper`（使用者的目錄）、`coreservicesd` 和 `launchservicesd`（CoreFoundation 問 main bundle）、自己的 Browser 的 rendezvous。
- 檔案：任何路徑的 metadata（`common.sb` 也放行；擋掉時多出 DiskArbitration 的查詢和發 sandbox extension 的嘗試）；執行檔和它的目錄本身（IOSurface 連線時 CoreFoundation 要 main bundle，不在 bundle 裡的程式的是執行檔的目錄：擋掉時 GPU process 在 `__CFCheckCFInfoPACSignature` 裡 SIGSEGV）；`/System/Library/Extensions`（GPU 的驅動 `AGXMetalG16G_B0.bundle`）和 `/System/Library/PrivateFrameworks`（`AGXCompilerCore`、`IOGPU`）；`SystemVersion`；`/usr/share/icu`、`/private/var/db/timezone`；全域的偏好設定（`/Library/Preferences/.GlobalPreferences.plist`，home 的 `.GlobalPreferences.plist`、`_m.plist` 和 `ByHost` 的那一份：找不到 `cfprefsd` 時 CoreFoundation 自己讀）；Metal 的快取（每次啟動都重寫 `com.apple.metal/<id>/{functions,libraries}N.{data,list}`：建 `.tmp`、改名、刪、設 xattr）。
- sysctl：`hw.memsize`、`kern.hv_vmm_present`、`kern.osproductversion`、`hw.perflevel` 開頭的；自己的 process 的 `pidinfo`、`rusage` 和 `setcontrol`（thread 的名字）。

擋掉之後照樣畫得出來的（Chromium 也不放行，或明寫擋掉）：`kern.bootargs`、`kern.willshutdown`、`analyticsd`、`tccd.system`、unified log 的設定（`com.apple.diagnosticd.filter.plist`，開著 `log stream` 時才讀）、`diagnosticd`、`cfprefsd` 的 daemon 和 agent 與它們的共用記憶體（Chromium 明寫擋掉 daemon）、`opendirectoryd.membership`、發給 `MTLCompilerService` 的、執行檔的目錄的 sandbox extension。

Chromium 放行、這台用不到所以沒放的：`cvmsServ`、`gpumemd`、`SecurityServer`、`PowerManagement`、`tsm.uiserver` 這些 Mach 服務；`IOHIDParamUserClient`、`RootDomainUserClient`、`IOSurfaceSendRight` 這些 IOKit class；`/Library/GPUBundles`、`user-preference-read`、`ipc-posix-shm`。給虛擬機的那幾條見已決定的事項第 34 條。

**另外試的**：

- Metal 的快取沒有時：profile 不給快取的目錄（每次都編 Viz 的 shader）時三個 GPU process 的測試照樣過；多擋下的只有讀快取（`functions.list` 這類）和發給 `com.apple.metalfe`、`com.apple.gpuarchiver` 的 sandbox extension（給 `MTLCompilerService`）。
- 擋掉 IOKit 的屬性（`(deny iokit-get-properties)`，renderer 的 profile 有）：GPU process 找不到 adapter，畫的兩個測試失敗（被擋的是 `AppleARMIODevice` 的 `supports-apt`）。所以 GPU process 的 profile 不擋。

**環境**（已決定的事項第 36 條）：用 RFC 0119 的 `getenv` logger（`DYLD_INSERT_LIBRARIES`，改成認得 `--type=gpu`）跑 GPU process 的五個測試：GPU process 問了 507 個名字，有值的只有清單上的（`__CF_USER_TEXT_ENCODING`、測試給的 `MTL_HUD_ENABLED`）。除了 renderer 也讀的系統的那些（`OS_ACTIVITY_`、`NS`、`CF`、`LIBDISPATCH_` 開頭的、`RUST_` 開頭的、`TZ`、`HOME`、`TMPDIR`、`USER`……），只有 GPU process 讀的是 Metal 的（`MTL_`、`METAL_`）、Apple 的 GPU 驅動和它的 shader 編譯器的（`AGX_`、`AGC_`）、Core Animation 的（`CA_`，約 280 個）、`FRAMEPACING_` 開頭的三個（Metal 的 frame pacing 的 signpost）和 wgpu 的 `WGPU_DX12_PRESENTATION_SYSTEM`（只有 Windows 有作用）。`AGX_`、`AGC_`、`CA_` 加進清單，後兩種沒加。`HOME` 不在清單上：CoreFoundation 沒有它時照使用者的紀錄找。

**做的時候定的細節**：

- profile 的參數是 Browser 的 pid、執行檔和它的目錄、home、使用者的快取目錄（`viz_platform::macos::darwin_user_cache_dir`），都是 sandbox 認得的路徑（連結走到底：`/var` 是 `/private/var`）。拿不到的不給，用到它的規則包在 `(when (string? (param …)))` 裡、整條不放行：少一個參數時 `string-append` 會讓 profile 編不過。
- 進 sandbox 在 `shell::start_gpu`：`main` 開了 trace 的檔案之後、log 和 trace 開始之前；進不了時印一行、以 5 結束，和 renderer 的一樣。
- `SystemInfo.getProcessInfo` 列出 GPU process：測試要它的 pid（問它在不在 sandbox 裡、讀它的環境）；Chrome 也列（type `GPU`）。測試在 GPU process 畫過之後才問它在不在 sandbox 裡：Browser 啟動它時就有 pid，那時它可能還沒進。

**新的測試**：

- `gpu_sandbox_macos::`（`shell` 的整合測試，10 個）：GPU process 在 sandbox 裡、`--no-sandbox` 時不在，畫出來的像素一樣（漸層、圓角、blur、字、透明度）；probe 進得去，`--no-sandbox` 時沒有東西可以試、以 2 結束；IOKit（`IOSurfaceRoot` 開得了，`IOAccelerator` 的 type 0 到 15 有開得了的、沒有被拒的，`IOHIDDevice`、`IOPMrootDomain`、`AppleKeyStore` 被拒）；Mach 服務（Core Animation 和 window server 找得到，自己的 rendezvous 找得到或不在、別的 pid 的找不到，十個不需要的被拒）；讀檔（全域的偏好設定讀得到；別的 app 的偏好設定、文件、`/etc/passwd`、home 和根目錄的列表、執行檔的目錄底下的 `deps` 被拒；文件的 metadata 讀得到，這是要知道的限制；執行檔和它的目錄的列表讀得到）；Metal 的快取（快取的目錄和 `com.apple.metal` 底下測試建的目錄列得出來，`functions.data`、`libraries1.list.tmp` 寫得了、讀得到、刪得掉，同一個目錄的 `other.data` 和快取的目錄本身底下的檔案寫不了、也沒有建出來）；改不了別的檔案（偏好設定、文件的寫、刪、`chmod`，`/tmp`）；碰不到 process 外面（listen、connect、syslog 的 socket、fork、執行程式、共用記憶體、對 Browser 送 signal 和問它、問 pid 1）；sysctl（`hw.memsize`、`kern.osproductversion` 讀得到，`kern.hostname`、`kern.bootargs` 被拒）；環境（在 sandbox 裡外都只有清單上的，`MTL_` 和 `MACHOPO_` 開頭的給了，token 和 `HOME` 沒有）。
- `shell` 的 `gpu_sandbox::tests`（2 個）：哪些名字給 GPU process；`--no-sandbox` 只算 `--` 之前的。
- `viz_platform` 的 `the_user_cache_directory_is_darwins`：和 `getconf DARWIN_USER_CACHE_DIR` 一樣、是目錄。
- `automation_pipe::the_process_info_tells_the_gpu_process`：`--gpu-process` 時第二個是 `{"type": "GPU", "id": <pid>}`。

**Mutation test**（`mutants-stage4b.toml`，25 個，`test.py mutate --keep-going`）：

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| profile 放行所有的 IOKit user client | `gpu_sandbox_macos::a_gpu_process_opens_the_gpus_user_clients_and_no_others` |
| profile 不放行 GPU（`IOAccelerator`） | 同上 |
| profile 不放行 Core Animation 的 render server | `gpu_sandbox_macos::a_gpu_process_looks_up_core_animation_and_no_service_it_does_without` |
| profile 放行所有的 Mach 服務 | 同上 |
| profile 放行讀所有的檔案 | `gpu_sandbox_macos::a_gpu_process_reads_the_global_preferences_and_no_file_of_the_users` |
| profile 不放行任何 metadata | 同上 |
| 執行檔和它的目錄讀不到 | 同上 |
| 執行檔的目錄裡的東西都讀得到 | 同上 |
| home 的全域偏好設定讀不到 | 同上 |
| profile 不知道 home | 同上 |
| Metal 的快取裡什麼名字都寫得了 | `gpu_sandbox_macos::a_gpu_process_writes_only_metals_shader_cache` |
| Metal 的快取不放行 | 同上 |
| profile 不知道快取的目錄 | 同上 |
| 問得了別的 process | `gpu_sandbox_macos::a_gpu_process_reaches_nothing_outside_its_process` |
| 問自己的那幾種也問得了別人 | 同上 |
| sysctl 全部讀得到 | `gpu_sandbox_macos::a_gpu_process_reads_what_metal_asks_of_the_machine_and_not_what_names_it` |
| GPU process 不進 sandbox | `gpu_sandbox_macos::a_sandboxed_gpu_process_draws_as_one_outside_does` |
| GPU process 沒被告訴 `--no-sandbox` | 同上 |
| GPU process 拿到 Browser 的整個環境 | `gpu_sandbox_macos::a_gpu_process_has_only_the_listed_part_of_its_browsers_environment` |
| 繪圖的開關沒給 GPU process | 同上 |
| `--` 之後的 `--no-sandbox` 也算 | `gpu_sandbox::tests::no_sandbox_is_a_switch_before_the_attempt` |
| `getProcessInfo` 沒列 GPU process | `automation_pipe::the_process_info_tells_the_gpu_process` |
| 快取的目錄拿成暫存的目錄 | `viz_platform` 的 `the_user_cache_directory_is_darwins` |
| 快取的目錄留著 NUL | 同上 |
| 截斷的快取的目錄也拿 | 同上 |

**檢查**（第 4 階段做完，跑一次）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs，`protocol_overview.py --check` 都過。`cargo test --workspace --no-fail-fast`：71 個 target，8,721 個通過、2 個失敗、2 個 ignored。失敗的兩個都和這一段無關：

- `shell` 的 `webdriver::frames_of_another_site_are_worked_in`（「the element isn't in view」）：之前幾份 RFC 記過的負載下的不穩定，單獨跑三次都過。
- `net` 的 `websocket::tests::wss_handshake_uses_additional_trust_anchor_host_mapping_and_sec_fetch_headers`：等 server 收到握手的 5 秒逾時。單獨跑 13 次失敗 1 次（逾時，也是 5 秒），其他的 0.8 到 1.9 秒；`net` 的 lib 整個跑一次 236 個都過。`net` 這一段沒動。原因沒查到：這個測試的 TLS 驗證走 macOS 的 Security（`rustls_platform_verifier`），推測是那裡偶爾慢。

`test.py scenarios --gpu-process`：153 個都過。`test.py scenarios --window --gpu-process`（螢幕鎖著）：116 個，要焦點的 13 個照常失敗，其餘都過。Browser 收 renderer 訊息的程式沒動，`test.py browser fuzz` 沒跑。

**視窗裡的手動確認**（2026-12-21，使用者）：`cargo run -- --gpu-process` 的視窗，畫面、改大小、動畫和 GPU process 沒有 sandbox 時一樣；log 沒有 sandbox 的錯誤，GPU process 在 sandbox 裡找到 adapter、建了 `CAContext`、收到轉送的 VSync，關掉時它和 renderer 都以 0 結束。

### 第 5a 段（2026-12-21，macOS 26、Apple M4）

**做的時候定的細節**：

- 計數照 Chromium 的 `GpuProcessHost`：記最近當掉的次數和最後一次的時間，每次當掉先照經過的時間原諒（每滿 5 分鐘一次），再加這一次，到 3 次不開（`RecentCrashes`）。時間是 monotonic clock 的，機器睡著時不走，和 Chromium 在 macOS 上的 `TimeTicks` 一樣。
- 「Viz 畫不了」（`GpuFailed`）一條通道只說一次、是最後一則：Browser 的 IO thread 說了之後放掉那條通道上之後來的。UI thread 收到它時，舊的 GPU process 說的都處理完了，新的才啟動，晚到的訊息不用分是哪一個的（已決定的事項第 51 條的 (1)）。
- `VizSender` 的路有三種：Viz 的佇列、通道、不在了（`VizWay::Gone`）。machopo 結束時和最後一次失敗時 `GpuHost` 換成不在了（`VizSender::unbind`），之後每一份送的都回 `SendError::Gone`、VSync 的轉送停下（`takes_vsync`）。不在了的記得原本是不是 process（`is_process`）：machopo 正在結束時才啟動的 renderer 照樣要直連的通道、建不出時不啟動，不會改成從控制通道送 frame（GPU 是 process 時那是壞訊息）。
- 分頁的 sink 和 hierarchy 記在 `browser::HostFrameSinks`（每個 `WebContents` 一份，登記和 invalidate 都經過它；Chromium 的 `HostFrameSinkManager` 的 `frame_sink_data_map_`），重開時先 sink 再 hierarchy。Browser 的 UI 的那幾個由 `BrowserView` 自己重送。
- renderer process 的授權：還沒 ack 的退休由 `GrantedSinks` 記著（收到 `AckFrameLifecycleEpoch` 時拿掉到那個 epoch 的，`None` 的 epoch 是沒有 ack 的退休、一直留著到 process 結束）。重開時先 `connect_renderer`，再重送（號碼從 0 數），最後 `FromBrowser::Channel` 帶著數目（第 51 條的 (2)）。renderer 在 compositor thread 上收到第二條以後的通道時，給自己一則不指定 local root 的 `ContextLost`。
- `about:gpucrash` 在 GPU process 的 IO thread 上 `abort`（不經過 Viz 的 thread，Viz 卡住時也當得掉）；Linux 上先設成不 dump core：有 core 的收集器時，process 要等它讀完記憶體才結束（半分鐘以上），通道那時才關。thread 模式時 Browser 印一行、不做事。
- 讀鎖的代價（第 43 條說實作時量）：每送一則多一次 `RwLock` 的讀鎖（拿和放）。在這台 Mac 上用 `std::sync::RwLock` 量 5,000 萬次（release、三輪）：沒有人搶時一次約 4.3 ns；另一條 thread 同時不停地拿同一個讀鎖時約 40 ns（讀者不互等，但共用鎖的那個 word，cache line 在兩個核心之間搬）。送的人是 UI thread、IO thread 和 VSync 的 thread，後兩者每秒最多幾百則，實際上幾乎不搶。

**新的測試**：

- `browser` 的 `gpu_host::tests`：`the_third_crash_of_late_is_one_too_many`（最近的第 3 次不開；每 5 分鐘原諒一次）、`a_gpu_process_that_ran_and_went_is_started_again`（截圖拿到 `None`、`GpuInfo` 不算了、新的通道照樣讀）、`a_gpu_process_that_never_ran_is_not_started_again`（之後往 Viz 送的立刻失敗、不收 VSync）、`viz_failing_is_the_last_a_gpu_process_says`、`a_gpu_process_started_again_draws_into_the_output_as_it_is`（大小、scale、底色）。
- `browser` 的 `host_frame_sinks::tests`（新的檔案）：`a_gpu_process_told_again_keeps_what_the_one_gone_kept`（invalidate 的 sink 帶走它的 hierarchy；沒有人讀的期間送的也記著）、`sinks_are_told_again_before_the_hierarchy`。
- `browser` 的 `render_process_host::tests::a_gpu_process_started_again_is_told_what_a_process_may_do_now`：先給 sink，退休的 4 個裡 ack 過的不送、沒 ack 的先給再退休、沒有 ack 的（`None`）一直留著；撤銷過的 parent 先 `Restored` 再嵌入，沒撤銷過的只有嵌入；號碼從 0 數。
- `browser` 的整合測試：`gpu_process::a_gpu_process_that_crashed_is_started_again_and_draws`（真的 GPU process：當掉、重開、pid 換了、display 留著、停到新的要拍子，從舊的 `CompositorFrameSinkSender` 畫的到新的，結束之後送的是 `Gone`）；`site_per_process::a_gpu_process_started_again_is_told_the_tab_again_in_process` 和 `_multi_process`（Viz 的登記和重開前的一樣、sink 在 hierarchy 之前，授權 sink 在嵌入之前，兩個 sink 都重畫）；`renderer_process::a_renderer_is_given_a_channel_to_a_gpu_process_started_again_with_its_grants`（真的 GPU process 和假的 renderer process，新的通道帶的授權是 1 個）；`navigation::the_gpu_crash_url_crashes_only_a_gpu_process_and_navigates_nowhere`。改的：`site_per_process::a_renderer_process_tells_viz_the_epoch_it_acknowledged` 加上 ack 之後重開，只重送 sink、不重送退休；`navigation::the_gpu_crash_url_loses_the_gpu_and_navigates_nowhere` 改名 `the_gpu_lost_url_…`；`gpu_message_fuzz` 照 `GpuHostOutcome` 重開時讓分頁和 renderer 重送。
- `protocol`：`viz::tests::a_way_to_viz_gone_for_good_is_gone_for_every_copy`；`frame_sink_channel::tests::a_channel_in_place_of_another_counts_its_grants_again`（舊通道晚到的不算、不結束新的；等著的丟掉；最後的 ack 先重送；授權照新通道的數目等）、`once_the_channel_is_over_nothing_waits_till_another_comes`（原本的 `once_the_channel_is_over_nothing_waits` 加上之後又來一條）。
- `viz` 的 `sink_auth::tests::a_frame_drawn_before_restored_revocations_is_dropped`：撤銷到第幾號之前畫的、嵌了不認得的丟掉，之後畫的照樣嚴格；不是那個 process 的 sink 的 `Restored` 沒有作用。
- `compositor`：`proxy_main::` 的 `two_local_roots_interleave_broadcast_context_lost_and_retire_independently` 改成不指定 local root 的 `ContextLost` 到兩個 local root、`BeginFrame` 照舊沒有人收；`single_thread_proxy::tests::a_host_that_wanted_begin_frames_as_its_sink_was_lost_says_so_again`。
- `shell`：`automation_pipe::renderers_draw_again_by_new_channels_to_a_gpu_process_started_again`（`about:gpucrash` 之後兩個 renderer process 在新的 GPU process 上重畫，檢查的像素在有兩種顏色的 tile 裡，不是單色的 quad）、`browser_view::a_gpu_process_started_again_is_told_the_windows_sink_again`。
- 情境：原本的 `gpu-crash`（device 遺失）改名 `gpu-lost`、輸入 `about:gpulost`；新的 `gpu-crash`：先畫過一次（還沒跑起來就當掉的不重開），輸入 `about:gpucrash`，藍色方塊還在動、按鈕點得到（Viz 是 thread 時 `about:gpucrash` 不做事，一樣過）。

**Mutation test**（`mutants-stage5a.toml`，57 個，`test.py mutate --keep-going`）：第一輪抓到 51 個，沒抓到的 6 個補了測試（下面標「補」的），只拿那 6 個重跑，都抓到了。

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| 很久以前的當掉永遠不原諒 | `gpu_host::tests::the_third_crash_of_late_is_one_too_many` |
| 最近的第 3 次也重開 | 同上 |
| 說過用什麼 GPU 畫的不算跑過 | `gpu_host::tests::a_gpu_process_that_ran_and_went_is_started_again` |
| 沒跑過的也重開 | `gpu_host::tests::a_gpu_process_that_never_ran_is_not_started_again` |
| 舊的 GPU process 要的截圖一直等 | `gpu_host::tests::a_gpu_process_that_ran_and_went_is_started_again` |
| 舊的說的（`GpuInfo`）留著 | 同上 |
| 輸出現在的大小、scale 沒留給新的 | `gpu_host::tests::a_gpu_process_started_again_draws_into_the_output_as_it_is` |
| 底色沒留給新的 | 同上 |
| 說了 Viz 畫不了之後又說 | `gpu_host::tests::viz_failing_is_the_last_a_gpu_process_says` |
| GPU process 不在時 display 照樣送拍子 | `gpu_process::a_gpu_process_that_crashed_is_started_again_and_draws` |
| 往 Viz 的路沒換到新的 | 同上 |
| Viz 不在了之後還收拍子 | 同上 |
| machopo 結束時往 Viz 的路沒換成不在了 | 同上 |
| 最後一次失敗時往 Viz 的路沒換成不在了（補） | `gpu_host::tests::a_gpu_process_that_never_ran_is_not_started_again` |
| 不在了的路忘了它原本是 process | `renderer_process::a_renderer_with_no_channel_to_the_gpu_process_doesnt_start` |
| 不在了的路還收訊息 | `protocol` 的 `viz::tests::a_way_to_viz_gone_for_good_is_gone_for_every_copy` |
| GPU process 被要求當掉時不當 | `gpu_process::a_gpu_process_that_crashed_is_started_again_and_draws` |
| 登記的 sink 沒記著 | `host_frame_sinks::tests::a_gpu_process_told_again_keeps_what_the_one_gone_kept` |
| invalidate 的 sink 的 hierarchy 留著 | 同上 |
| 拿掉的嵌入留著 | 同上 |
| 先重送 hierarchy、再重送 sink | `host_frame_sinks::tests::sinks_are_told_again_before_the_hierarchy` |
| 分頁什麼都不重送 | `site_per_process::a_gpu_process_started_again_is_told_the_tab_again_*` |
| 子 frame 的 sink 沒記著 | 同上 |
| `about:gpulost` 什麼都不做 | `navigation::the_gpu_lost_url_loses_the_gpu_and_navigates_nowhere` |
| thread 模式下 `about:gpucrash` 讓 device 遺失 | `navigation::the_gpu_crash_url_crashes_only_a_gpu_process_and_navigates_nowhere` |
| `about:gpulost` 當成讓 GPU process 當掉 | `navigation::the_gpu_` 的兩個 |
| 重送的授權接著原本的號碼數 | `render_process_host::tests::a_gpu_process_started_again_is_told_what_a_process_may_do_now` |
| ack 過的退休也留著 | 同上 |
| 沒有 ack 的退休收到任何 ack 就拿掉 | 同上 |
| 退休中的不記 | 同上 |
| 退休中的只重送退休、沒先給 | 同上 |
| 撤銷不重送 | 同上 |
| 沒撤銷過的 parent 也送 `Restored` | 同上 |
| Browser 的 process 裡的 renderer 不 context lost | `site_per_process::a_gpu_process_started_again_is_told_the_tab_again_in_process` |
| renderer 的 ack 沒交給它的授權 | `site_per_process::a_renderer_process_tells_viz_the_epoch_it_acknowledged` |
| 新的通道說授權是 0 個（補） | `renderer_process::a_renderer_is_given_a_channel_to_a_gpu_process_started_again_with_its_grants` |
| 等著舊通道的留給新的 | `protocol` 的 `frame_sink_channel::tests::a_channel_in_place_of_another_counts_its_grants_again` |
| 舊通道說的授權算到新的 | 同上 |
| 之前知道的授權算到新的 | 同上 |
| 最後的 ack 沒告訴新的 | 同上 |
| 最後的 ack 沒記著 | 同上 |
| 結束了的通道上說的授權也算 | 同上 |
| 舊通道結束時新的也結束 | 同上 |
| renderer process 在新的通道上不 context lost（補） | `automation_pipe::renderers_draw_again_by_new_channels_to_a_gpu_process_started_again` |
| renderer process 照沒有通道時那樣聽授權 | `automation_pipe::renderers_draw_by_their_own_channels_to_a_gpu_process` |
| 不指定 local root 的 context lost 沒有人收 | `compositor` 的 `proxy_main::` 的 `two_local_roots_interleave_broadcast_context_lost_and_retire_independently` |
| renderer 的 compositor context lost 之後只在改變時說要 `BeginFrame` | `test.py scenarios --gpu-process gpu-crash` |
| UI 的 compositor context lost 之後只在改變時說要 `BeginFrame`（補） | `compositor` 的 `single_thread_proxy::tests::a_host_that_wanted_begin_frames_as_its_sink_was_lost_says_so_again` |
| 視窗的 sink 沒重新登記（補） | `browser_view::a_gpu_process_started_again_is_told_the_windows_sink_again` |
| 視窗的 hierarchy 沒重新登記 | `test.py scenarios --gpu-process gpu-crash` |
| 分頁沒被告知重開 | 同上 |
| renderer 沒被告知重開 | 同上 |
| 視窗的 UI 沒 context lost | 同上 |
| 視窗不理 GPU process 重開 | 同上 |
| Viz 不知道之前撤銷過 | `viz` 的 `sink_auth::tests::a_frame_drawn_before_restored_revocations_is_dropped` |
| 不是那個 process 的 sink 的 `Restored` 也算（補） | 同上 |
| 嵌了不認得的 surface 的 frame 不管什麼時候畫的都丟掉 | 同上 |

沒抓到的那 6 個是怎麼漏的：測試頁只有純色的背景，compositor 把整塊同色的 tile 畫成單色的 quad、不用 shared image，renderer 沒有 context lost 也畫得出來；新通道的授權數目只在 GPU process 先收到 renderer 的 frame 時看得出來（競爭）；最後一次失敗之後 machopo 本來就要結束；UI 只在用手拖拉改大小時要 `BeginFrame`，情境的 `resize` 在真視窗裡也是立刻套用；情境看不到工具列；`sink_auth` 的那個測試在 process 被拒之後才試，被拒的 process 之後送的都丟掉。

**找到的 bug**：

- renderer 在新的 GPU process 上不重畫：renderer 的 IO thread 送的不指定 local root 的 `ContextLost`，compositor thread 當成沒有去處的訊息丟掉（「unrouted compositor message dropped」）。`test.py scenarios --gpu-process gpu-crash` 在 `capture after` 拿不到 frame 時發現：只有 Browser 的 UI 重畫了。改成交給每一個 local root（`proxy_main.rs`），其他不指定 local root 的照舊丟掉。
- compositor 在新的 Viz 上不要 `BeginFrame`：context lost 之後 compositor 想要的和之前一樣，「只在改變時說」就不說，新的 Viz 沒被要過。改成 context lost 時一定說一次（`proxy_impl.rs`、`single_thread_proxy.rs`；Chromium 的新 `LayerTreeFrameSink` 也重新要）。
- 換成不在了之後 `is_process` 變成 false，`renderer_process::a_renderer_with_no_channel_to_the_gpu_process_doesnt_start` 失敗：GPU process 已經結束時才啟動的 renderer 被當成 thread 模式的、沒有通道照樣啟動。改成 `Gone { process }`（上面）。
- 新的 `gpu-crash` 情境一開始就輸入 `about:gpucrash`，GPU process 還沒說它用什麼 GPU 就當掉，照第 40 條不重開，machopo 結束。情境先 `capture` 一次，等它畫過。這是第 40 條要的行為，不是 bug；記在情境的註解。

**檢查**：改到的 crate 的測試都過：`protocol` 121 + 25 + 8 個（doctest）、`viz` 201 個、`compositor` 245 個、`renderer` 357 個、`browser` 359 + 469 個、`shell` 130 + 17 + 1,139 個。這六個 crate 的 `cargo clippy --all-targets -- -D warnings`：抓到 `tell_again` 的型別太複雜，改成先把嵌入的授權排成一列再送，那兩個 mutation（撤銷不重送、沒撤銷過的也送 `Restored`）重跑都抓到。`cargo fmt --check`；`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs；`protocol_overview.py --check`。整個 workspace 的測試和 clippy 照規則在第 5 階段做完時跑。

**情境**：`python3 scripts/test.py scenarios`（thread 模式）155 次、`--gpu-process` 155 次，都過；`--window --gpu-process gpu-crash gpu-lost` 2 次都過。看過 `gpu-crash` 恢復之後的截圖：工具列和頁面都畫了，點擊的計數是 1。那一次的 log 裡，從 GPU process 當掉（IO thread 上 `abort`）到 Browser 開的新的拿到通道約 13 ms，再 22 ms 找到 adapter。

**fuzzer**：`python3 scripts/test.py browser fuzz --side-by-side --minutes 3`（四個同時、各 3 分鐘；`gpu_message` 照 `GpuHostOutcome` 重開）：`renderer_message` 103,294 次、`compromised_renderer` 32,153 次、`gpu_message` 247,392 次、`renderer_to_gpu` 231,612 次，沒有找到東西。

**速度**：用到真的 GPU process 的整合測試每個要幾秒（GPU process 是整個測試執行檔再跑一次）；新的 `renderer_process::a_renderer_is_given_a_channel_to_a_gpu_process_started_again_with_its_grants` 約 10 到 14 秒，最後 2 秒是測試結束時新的 GPU process 還在啟動，Browser 等滿 `browser::shutdown::LIMIT` 才 kill（「shutdown gave up on the GPU process」）。

### 第 5b 段（2026-12-21，macOS 26、Apple M4）

**做的時候定的細節**：

- 結束碼是 6（`viz::GPU_HUNG_EXIT`），不照 Chromium 的 `RESULT_CODE_HUNG`（2）：machopo 的 2 已經是 child process 沒有通道，3 是 Viz 啟動不了，4 是 renderer 當掉，5 是進不了 sandbox。Browser 照結束碼在「the GPU process ended」那一行記 `hung=true`。結束用 `ipc::platform::terminate_current_process_immediately`（`_exit`；Windows 是 `TerminateProcess`）：卡住的 thread 可能拿著一般的結束要等的東西。
- 進出工作的計數（`viz::WatchedThread`，Chromium 的 `arm_disarm_counter_`）是一個 `Arc<AtomicU64>`：看著的 thread 寫、watchdog 讀，兩邊都活得比啟動它們的久，開始時各拿一份。`Relaxed`：只看奇偶和有沒有變，不靠它看別的記憶體。每個工作寫兩次，每次檢查讀一次；過了 `u64::MAX` 會繞回 0，但 2^64 是偶數，奇偶不變。
- 工作的界線：thread 一開始就在工作裡，只有等下一件事時出來（`Task::idle`）：`CrGpuMain` 等 `VizCompositorThread` 的命令，`VizCompositorThread` 等 `wait_for_event`、等 `CrGpuMain` 建好 device、等它結束。所以 `CrGpuMain` 建 device 和關掉 renderer 都算在工作裡（Chromium 從建 watchdog 時就看，到 `OnInitComplete` 才解除），`VizCompositorThread` 等它時不算：卡在那裡時 watchdog 說的是 `CrGpuMain`。
- watchdog 在 GPU process 拿到通道之後、Viz 的 thread 起來之前開始（Chromium 在 `GpuInit::InitializeAndStartSandbox` 裡），Viz 結束時停：丟掉 `GpuWatchdog` 時它的等待當場結束，不等到下一次檢查。啟動不了 watchdog 的 thread 時記一行 warn，照樣跑。
- `about:gpuhang`：Browser 送 `GpuDebug::Hang` 給 GPU process 的 IO thread，它交給 Viz（`DisplayMsg::Hang`），Viz 交給 `CrGpuMain`（`VizToGpu::Hang`），`CrGpuMain` 一直 `park`，不空轉：watchdog 看的是時間，不是 thread 做什麼。Chromium 的 `GpuServiceImpl::Hang` 也是從 IO thread 丟給 GPU main thread（`gl::Hang`）。沒有 watchdog 的 Viz（thread 模式、`--disable-gpu-watchdog`）收到時記一行、不卡：沒有東西會結束它。
- 開關照第 53 條：Browser 的 `main` 讀，記在 `shell::gpu_watchdog`（一個 `OnceLock`），`gpu_process_launcher` 加到命令列（預設的什麼都不加），GPU process 在 `start_gpu` 讀回來（`--` 後面的不看，那是 sandbox 的 probe 的）。兩個一起給 Browser 是錯誤，期限要是從 1 開始的整數秒。
- 測試 binary 自己起的 GPU process 不開 watchdog，端到端的卡住在 `shell` 測（第 53 條的最後，使用者確認）。查的過程：原本 `browser` 的 `gpu_process::` 有一個 2 秒期限的卡住測試，單獨跑過、和其他 GPU process 的測試一起跑時失敗：GPU process 在建 device 時就被 watchdog 結束了（log：「the GPU process hung … thread="CrGpuMain" timeout=2s」）。量 `GpuContext::new`：時間都在 wgpu 的 `enumerate_adapters`，同時 5 個 GPU process 時 12.8 秒，單獨 3.5 秒；`viz` 的測試 binary 裡也一樣，第一次 3.2 秒（最慢量到 27 秒）、之後 67 µs；machopo 執行檔的 GPU process 是 9 到 17 ms，有沒有 sandbox 都一樣，清空環境變數也一樣慢。`sample` 在啟動 1 秒後還停在 `_dyld_start`。同一個 `viz` 的測試 binary 複製到空的目錄跑，整個測試 0.94 秒、第二次 0.03 秒：慢的是 `target/debug/deps`（約 60 萬個檔案、78 GB，這份 RFC 開始以來沒有 `cargo clean`），和 `docs/testing.md` 記的 CoreText 讀執行檔的目錄是同一類（那裡補了這次的數字）。哪個系統元件讀它沒有查。

**新的測試**：

- `viz` 的 `gpu_watchdog::tests`（新的檔案）：`a_thread_is_odd_in_a_task_and_even_when_idle_in_it_or_out_of_it`、`a_thread_in_the_same_task_as_the_check_before_is_hung`、`a_thread_idle_or_through_tasks_is_not_hung`、`a_check_late_doesnt_count_what_the_threads_did`、`after_the_machine_slept_a_check_waits_twice_as_long`（檢查的判斷，給定的時間）；`the_watchdog_names_a_thread_stuck_in_a_task_and_stops`、`a_watchdog_dropped_stops_at_once`（真的 thread）；`a_process_stuck_in_a_task_ends_as_hung`（把自己的測試 binary 再跑成 `hanging`，一條 thread 卡在工作裡，結束碼是 6）。
- `viz` 的 `thread::tests`：`watched_threads_wait_out_of_their_tasks_and_crgpumain_hangs_as_asked`（兩條 thread 都跑過工作之後，等著時計數是偶數；`DisplayMsg::Hang` 之後 watchdog 說 `CrGpuMain`）、`crgpumain_stuck_starting_or_ending_is_hung_and_viz_waiting_for_it_isnt`（`CrGpuMain` 卡在建 device、卡在關掉 renderer，兩次 watchdog 都說 `CrGpuMain`，不是排在前面的 `VizCompositorThread`）、`crgpumain_unwatched_doesnt_hang`（沒有 watchdog 時 `Hang` 之後照樣關掉 renderer、Viz 結束）。
- `shell`：`gpu_watchdog::tests` 的三個（期限的寫法；Browser 寫的 GPU process 讀得回來、預設的不寫；只讀 `--` 之前的）；`machopo` 的 `the_gpu_processs_watchdog_is_as_its_switches_say`（開關、一起給是錯誤、`--help`）；`automation_pipe::a_gpu_process_that_hung_is_ended_by_its_watchdog_and_another_draws`（machopo 執行檔、`--gpu-watchdog-timeout-seconds=2`：輸入 `about:gpuhang`，20 秒內換了 GPU process（比預設的 25 秒短，所以是開關的期限結束它的），頁面和兩種顏色的 tile 都重畫，log 有「the GPU process hung」、`CrGpuMain` 和 `hung=true`）。同一個檔案裡等某一點畫成某個顏色的兩份 closure 合成 `drawn`。
- `browser`：`navigation::the_gpu_hang_url_hangs_only_a_gpu_process_and_navigates_nowhere`（Viz 是 thread 時什麼都不送、不導覽）；`a_page_may_navigate_to_about_blank_alone` 和 `popup_blocker` 的網址加了 `about:gpuhang`。`gpu_process` 的測試 GPU process 改成不開 watchdog。

沒有加情境：`gpu-crash` 情境已經走了重開之後視窗換到新的 GPU process 的那條路，卡住只差結束的原因；情境也沒有給一個情境帶開關的寫法。

**Mutation test**（`mutants-stage5b.toml`，34 個，`test.py mutate --keep-going`）：第一輪抓到 32 個。沒抓到的一個是 Browser 把卡住的結束碼看反了：測試只看 log 裡有沒有 `hung=true`，最後正常結束的 GPU process 在看反時也印 `hung=true`；改成照順序看兩行「the GPU process ended」（先卡住的、後正常結束的）。另一個是 mutation 本身編不過（`None` 要寫型別），改了。只拿這兩個重跑，都抓到了。

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| 整段時間都在等的 thread 也算卡住 | `gpu_watchdog::tests::a_thread_idle_or_through_tasks_is_not_hung` |
| 在和上次不同的工作裡也算卡住 | 同上 |
| 不記上一次的計數 | `gpu_watchdog::tests::a_thread_in_the_same_task_as_the_check_before_is_hung` |
| 晚到的檢查也算 | `gpu_watchdog::tests::a_check_late_doesnt_count_what_the_threads_did` |
| 晚了剛好 5 秒的也不算 | 同上 |
| 看不出機器睡過 | `gpu_watchdog::tests::after_the_machine_slept_a_check_waits_twice_as_long` |
| 兩個時鐘差剛好 1 秒就算睡過 | 同上 |
| 睡過之後的下一次不等兩倍 | 同上 |
| 等的時候還在工作裡 | `gpu_watchdog::tests::a_thread_is_odd_in_a_task_and_even_when_idle_in_it_or_out_of_it` |
| 工作結束時不出來 | 同上 |
| watchdog 說排在第一個的 thread，不是卡住的那個 | `gpu_watchdog::tests::the_watchdog_names_a_thread_stuck_in_a_task_and_stops` |
| 卡住的 process 以 0 結束 | `gpu_watchdog::tests::a_process_stuck_in_a_task_ends_as_hung` |
| `CrGpuMain` 等命令時在工作裡 | `thread::tests::watched_threads_wait_out_of_their_tasks_and_crgpumain_hangs_as_asked` |
| `VizCompositorThread` 等下一件事時在工作裡 | 同上 |
| `VizCompositorThread` 等 `CrGpuMain` 建 device 時在工作裡 | `thread::tests::crgpumain_stuck_starting_or_ending_is_hung_and_viz_waiting_for_it_isnt` |
| `VizCompositorThread` 等 `CrGpuMain` 結束時在工作裡 | 同上 |
| `CrGpuMain` 建 device 不算在工作裡 | 同上 |
| 沒有 watchdog 時 `CrGpuMain` 也卡 | `thread::tests::crgpumain_unwatched_doesnt_hang` |
| 有 watchdog 時 `CrGpuMain` 不卡 | `thread::tests::watched_threads_wait_out_of_their_tasks_and_crgpumain_hangs_as_asked` |
| `CrGpuMain` 被要求卡住時照樣往下 | 同上 |
| GPU process 的 thread 都不看 | `automation_pipe::a_gpu_process_that_hung_is_ended_by_its_watchdog_and_another_draws` |
| GPU process 的 IO thread 不把卡住交給 Viz | 同上 |
| watchdog 一開始就停 | 同上 |
| `about:gpuhang` 讓 GPU process 當掉 | 同上 |
| Browser 把卡住的結束碼看反（補） | 同上 |
| Browser 不把開關寫給 GPU process | 同上 |
| GPU process 不讀它的開關 | 同上 |
| Browser 不記開關 | 同上 |
| `about:gpuhang` 不是 debug URL | `navigation::the_gpu_hang_url_hangs_only_a_gpu_process_and_navigates_nowhere` |
| `--disable-gpu-watchdog` 讀成預設 | `shell` 的 `gpu_watchdog::tests::the_gpu_process_reads_only_its_own_switches_before_a_double_dash` |
| GPU process 連 `--` 後面的也讀 | 同上 |
| 期限 0 秒也行 | `shell` 的 `gpu_watchdog::tests::a_timeout_is_whole_seconds_from_one` |
| 預設的也寫在命令列上 | `shell` 的 `gpu_watchdog::tests::the_gpu_process_reads_back_what_the_browser_tells_it` |
| 兩個開關一起給也收 | `machopo` 的 `the_gpu_processs_watchdog_is_as_its_switches_say` |

沒做 mutation 的：丟掉 `GpuWatchdog` 時叫醒它的等待（`Drop` 丟掉 `stop`）：弄壞時 watchdog 的 thread 永遠不結束，`a_watchdog_dropped_stops_at_once` 卡在等它，只能等 mutation test 的逾時；啟動不了 watchdog 的 thread 時的那一行 warn。

**不穩定的測試**（做 5b 的檢查時跑出來，原因不是 5b 的改動，在這一段修）：

- `browser` 的 `site_per_process::a_renderer_process_tells_viz_the_epoch_it_acknowledged`（5a 加的）：整個 `browser` 的整合測試一起跑時失敗一次；只跑 `site_per_process::`、32 條 thread 時 6 輪失敗 3 次，單獨跑都過。訊息顯示重開之後 Viz 又被告知內層 frame 的 sink（`Own` 再 `Retire`），還多了另一個 process 的 `ChannelGone`。兩個原因：拿掉 frame 時退休的不只一樣、各有自己的 epoch，測試只等「renderer 的 ack 比之前大、Viz 也知道了」，機器忙時先等到較早的那個 epoch 就往下走，內層的 sink 還沒 ack，重開時照規則重送；中間那個 frame 的 process 結束之後，它的通道結束才由 IO thread 送 `ChannelGone`，比 `hosts.len() == 1` 晚，可能在測試清掉紀錄之後才到。改成等內層的 sink 退休的那個 epoch 被 ack、Viz 也知道了，並且等中間的 process 的 `ChannelGone` 記下來，再清紀錄、重開。
- `browser` 的 `site_per_process::two_same_site_iframes_share_process_in_process`（比這份 RFC 早）：同樣的跑法失敗過一次，第二個 iframe 的 sink 在測試的 Viz 的紀錄裡還沒有。Viz 在自己的 thread 上收到登記（2a 之後中間還多一條檢查的 thread），比 frame 進到 frame tree 晚；測試沒有等就讀。改成先等三個 sink 都記下來再比對。
- 修了之後同樣的跑法 10 輪，52 個都過；5a 靠第一個測試抓的 mutant（renderer 的 ack 沒交給它的授權）重跑，照樣抓到。

**查到的事**：開始 5b 時重讀 Chromium 的 `gpu_watchdog_thread.cc`，發現第 42 條寫錯了：Chromium 的 watchdog 只看 GPU main thread，Viz 的 compositor thread 由只記錄、不結束 process 的 `base::HangWatcher` 看。照「做到一半、有設計改變時」改了第 42 條原本的那一段，使用者確認兩條都看（理由寫在那一條）。

**檢查**：改到的 crate 的測試都過：`protocol` 121 + 25 + 8 個（doctest）、`viz` 213 個、`browser` 359 + 470 個、`shell` 133 + 18 + 1,140 個。這四個 crate 的 `cargo clippy --all-targets -- -D warnings`（第一次抓到計數的 `fetch_add` 沒寫 wrap 的理由，補了 `#[expect]`）、`cargo fmt --check`、`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs，`protocol_overview.py --check`（新的兩個 variant 照 `Crash` 不帶 `@boundary`，`MESSAGES.md` 不用改）都過。

**情境**：`python3 scripts/test.py scenarios`（thread 模式）155 次、`--gpu-process` 155 次，都過；`--window --gpu-process gpu-crash gpu-lost` 2 次都過，log 裡沒有 watchdog 結束 GPU process（當掉的那個是 SIGABRT，記成 `hung=false`），`gpu-crash` 恢復之後的截圖照舊。

### 第 5c 段（2026-12-21，macOS 26、Apple M4）

**做的時候定的細節**：

- 退到哪裡由嵌入端做（`browser::GpuFallBack`：給它那時的輸出，大小、scale 和底色，它回一個 `GpuLauncher::InProcess`）：Viz 畫進哪裡要從平台的視窗建，`browser` 不知道視窗。macOS 的視窗做自己的 `CAMetalLayer` 的 presenter（建不出時用 surface 的，和啟動時一樣）和新的 display link；沒有平台視窗的是 offscreen 的 texture、60 Hz 的計時器。只有 `GpuLauncher::Process` 帶它（`fall_back`），`--gpu-process` 要的不帶（`shell::GpuProcess` 的 `falls_back`：`main` 照沒給 `--gpu-process` 也沒給 `--in-process-gpu` 時才設；情境照 `MACHOPO_GPU_PROCESS` 沒設時才設）。現在沒有平台預設開 GPU process，所以 machopo 執行檔還走不到；5d 換預設之後才走得到。
- 什麼時候退：第 41 條的兩種，跑過的最近第 3 次當掉，和還沒說 `GpuInfo` 就失敗的；再加開不起來的（重開時 `start_again` 失敗，和 machopo 啟動時第一個就開不起來：啟動時退的不告訴嵌入端，它從頭就是 thread）。退的時候記一行 error，說為什麼、之後沒有 GPU process 的 sandbox。退了之後 `again` 拿掉，之後 Viz 再失敗照 thread 模式，machopo 結束；退不了（嵌入端做不出、thread 起不來）也是。
- `GpuHost` 告訴嵌入端 `GpuHostOutcome::FellBack`，嵌入端照重開那樣重送（`BrowserWindow` 兩個走同一段：UI 的 sink 和嵌入、每個分頁的 sink、每個 renderer process 的授權，最後 context lost）。thread 的 Viz 是新的，沒有舊的 GPU process 記的東西，和重開一樣。
- 送端的第三種換法 `VizSender::bind_queue`：換成 Viz 的佇列之後 `is_process()` 是 false，所以 Browser 看它的地方都跟著換：控制通道上的 frame 和 ack 不再是壞訊息、renderer 結束時 Browser 告訴 Viz 它的通道結束（`ChannelGone`）、之後啟動的 renderer 一開始就是 thread 的走法。VSync 的轉送也停：轉送的 closure 照 `takes_vsync()` 回答。
- renderer 換路（第 54 條）：`GrantedSinks::tell_again` 在 Viz 不是 process 時拿掉 renderer 的編號（`numbered_for`），授權不編號地重送，再在控制通道給 16 塊 tile 的 region、送 `FromBrowser::ViaBrowser`。renderer 的 IO thread 收到時把 `VizChannel` 換成 `Browser`：關掉舊的通道、丟掉等著的、先重送最後一個 ack、叫醒等 region 的；之後的 GPU process 的通道來了也關掉、編號不變，舊通道的結束和「到第 N 號了」不算。然後交給 compositor thread 一則不指定 local root 的 `ContextLost`。
- 舊的 display link：`GpuHost` 退的時候丟掉（`forward_ticks` 設了之後收不回，macOS 的 `DisplayLinkMac` 轉送的那一份留著會一直轉）；視窗收到任何 Viz 的事件時看 Viz 是不是 process，不是就丟掉 `CALayerHost`（`Running::show_viz`）。
- 查到 `docs/limitations.md` 的「renderer 還能讓 Browser 結束的地方」還寫著 GPU process 結束時不重開（5a 之前的），一起改了。

**新的測試**：

- `protocol` 的 `frame_sink_channel::tests`：`once_no_gpu_process_runs_what_is_sent_goes_by_the_browser_at_once`（等著的丟掉、最後一個 ack 先送、舊通道關掉，之後的不等授權，舊通道說的不算）、`once_no_gpu_process_runs_the_regions_are_the_browsers_and_no_channel_comes`（等 region 的拿到控制通道的、之後來的通道關掉）；`viz::tests::a_way_to_viz_bound_to_a_queue_sends_there_from_every_copy`。
- `browser` 的 `gpu_host::tests`：`a_gpu_process_past_its_crashes_falls_back_for_good`（第 3 次退、照那時的輸出做、之後失敗就是失敗）、`a_gpu_process_that_fails_as_it_starts_falls_back_at_once`、`viz_that_cant_fall_back_is_viz_failing`、`a_gpu_process_that_doesnt_start_falls_back_as_it_is_launched`（啟動時開不起來：能退的退、不能的啟動失敗）。
- `browser` 的整合測試：`gpu_process::a_gpu_process_none_starts_again_in_place_of_falls_back_without_its_display`（真的 GPU process 當掉、重開時開不起來：display 放掉、轉送停、送到佇列）；`renderer_process::once_no_gpu_process_runs_renderers_send_by_the_browser`（真的 GPU process 和真的 renderer：頁面先在 GPU process 裡畫好、renderer 閒下來，退之後 renderer 經過 Browser 把它全部重畫、Viz 照 `SinkGrants` 檢查都收、tile 在 Browser 給的 shared memory 裡；之後的分頁的 renderer 一開始就經過 Browser；第一個 renderer 結束時 Viz 聽到 `ChannelGone`）。
- `shell`：`windowless::a_gpu_process_by_default_that_cant_run_falls_back_to_viz_in_the_browser`（machopo 執行檔的 GPU process，當掉三次，第三次之後沒有 GPU process，同一個 renderer process 把 `#b` 畫回來；開不起來的一開始就是 thread）；`machopo` 的 `where_viz_runs` 加上要的不退、預設的退。

沒有加情境：第 55 條，視窗那段到 5d 和換預設一起測。

**Mutation test**（`mutants-stage5c.toml`，24 個，`test.py mutate --keep-going`）：第一輪抓到 22 個。沒抓到的兩個：

- renderer 沒把 context lost 交給 compositor：那時拿 `shell` 的測試抓，它當掉三次，每次 GPU process 一說 `GpuInfo` 就當掉，第三次時 renderer 還在畫，不用 context lost 也會送 frame；改成每次當掉前先等頁面畫好，照樣沒抓到（shell 那邊有別的讓 renderer 重畫的東西，沒有查是哪一個），所以 shell 的測試改回原樣。改由 `browser` 的 `renderer_process::once_no_gpu_process_runs_renderers_send_by_the_browser` 抓：先在 GPU process 裡把頁面畫好（等 Viz 確認那個 frame，renderer 沒有東西要畫了），再讓它當掉、退。重跑抓到了（renderer 不再畫，測試等不到重畫的 frame）；這個測試之後連跑 30 次、整個 `browser` 的整合測試 3 次都過。
- 退的時候 Browser 不在 renderer 的控制通道上先給 tile 的 region：等價。renderer 沒有空的 region 時 `ipc` 自己向給的那一端要（`Control::Wanted`），Browser 的 IO thread 在同一輪給，只差第一批 tile 多等一趟來回。記在 `docs/test-gaps.md` 的「等價、不用處理的 mutation」。啟動時的同一段先給也是一樣的。

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| 換成經過 Browser 時，等 GPU process 的照樣等 | `protocol` 的 `frame_sink_channel::tests` 的兩個新測試 |
| 經過 Browser 時最後一個 ack 不先送 | 同上 |
| 換成經過 Browser 時舊的通道不關 | 同上 |
| 換成經過 Browser 時不叫醒等 region 的 | 同上 |
| 之後來的 GPU process 的通道照樣接 | 同上 |
| 舊通道的結束讓經過 Browser 的路也結束 | 同上 |
| 經過 Browser 時等 region 的拿不到 | 同上 |
| 經過 Browser 送的送到別處 | 同上 |
| 給 sink 的訊息當成 ack 送給 Browser | 同上 |
| 換成佇列之後還往原本的地方送 | `protocol` 的 `viz::tests::a_way_to_viz_bound_to_a_queue_sends_there_from_every_copy` |
| renderer 收到時不換路 | `browser` 的 `renderer_process::once_no_gpu_process_runs_renderers_send_by_the_browser` |
| renderer 沒把 context lost 交給 compositor（補） | 同上 |
| Browser 不告訴 renderer Viz 在 Browser 裡 | 同上 |
| 退了之後控制通道上的 frame 照樣是壞訊息 | 同上 |
| 退了之後 renderer 結束時不告訴 Viz 它的通道結束 | 同上 |
| 開不了的 GPU process 不退 | `browser` 的 `gpu_host::tests` |
| 退的時候往 Viz 的路不換 | 同上 |
| 嵌入端做不出 Viz 時照樣算退了 | 同上 |
| 一開始就開不起來的不退 | 同上 |
| 退的時候留著原本的 display | `browser` 的 `gpu_process::a_gpu_process_none_starts_again_in_place_of_falls_back_without_its_display` |
| `--gpu-process` 要的也退 | `machopo` 的 `where_viz_runs` |
| 沒有平台視窗的 GPU process 不退 | `shell` 的 `windowless::a_gpu_process_by_default_that_cant_run_falls_back_to_viz_in_the_browser` |
| 退的時候不告訴視窗重送 | 同上 |
| Browser 在 renderer 的控制通道上不先給 region | 沒抓到，等價（見上） |

沒做 mutation 的：macOS 的視窗退的那段（`window_fall_back`、`Running::show_viz` 拿掉 `CALayerHost`），第 55 條，5d 用真視窗的 `gpu-fallback` 情境測，記在 `docs/test-gaps.md`；退的時候記的那一行 error。

**不穩定的測試**（做 5c 的檢查時跑出來，原因不是 5c 的改動）：

- `shell` 的 `webdriver::frames_of_another_site_are_worked_in`（比這份 RFC 早）：整個 `shell` 的整合測試一起跑 6 次失敗 1 次；只跑 `webdriver::` 時 12 輪失敗 5 次，在 5b 的 commit 上 12 輪失敗 11 次，單獨跑都過。失敗在點跨網站 iframe 裡的按鈕：「element not interactable」。在 `dom_api` 加暫時的輸出，看到那時子 frame 的 viewport 是 0×0：它的大小要等父 frame 拿到子 frame 的 surface 之後再跑一次 lifecycle、送出 `SynchronizeChildVisualProperties`，經過 Browser 才到；測試在子 frame 載入之後馬上點，沒有東西等這件事。改成先等子 frame 的 `innerWidth`、`innerHeight` 是 iframe 的大小再點（只改測試），同樣的跑法 12 輪都過。
- `shell` 的 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths`（`open profile 2: InUse`）：整個 `shell` 的整合測試一起跑 6 次失敗 2 次，單獨跑過。已經記在 `docs/test-gaps.md`（加了這次的日期），原因還沒查，這段沒有處理。

**查到的事**：

- 寫 `shell` 的測試時，單獨跑新測試和原本的 `windowless::screenshots_are_saved_at_the_windows_size` 都失敗（後者是 thread 模式、和這段無關：「no frame showing the page was drawn」）。量到 Browser 的 process 裡第一次建 Viz 要將近 50 秒；同一個測試 binary 複製到空的目錄跑，兩個 3.4 秒都過。和 5b 查到的是同一件事，`target/debug/deps` 長到 62.5 萬個檔案。使用者同意之後 `cargo clean`（刪了 920,887 個檔案、294.8 GiB），重編之後的數字在下面。
- 拿 5b 的 commit 比對 webdriver 的測試時，在暫存的 worktree 用同一個 `target/` 編。回到這裡編時，cargo 把 worktree 編出來的 workspace crate 當成這裡的（相對的路徑一樣、時間比較新），renderer 對著 5b 的 `protocol` 編不過；把這裡改過的檔案 `touch` 之後重編。之後比對舊的 commit 用另一個 `target/`。

**檢查**：改到的 crate 的測試都過：`protocol` 124 + 25 + 8 個（doctest）、`renderer` 357 個、`browser` 363 + 472 個、`shell` 133 + 18 + 1,141 個。這四個 crate 的 `cargo clippy --all-targets -- -D warnings`（第一次抓到兩個太複雜的型別：`start_gpu_process` 的回傳值改成有名字的 `GpuProcessStarted`，`shell` 的測試的 pump 加了型別的別名）、`cargo fmt --check`、`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs，`protocol_overview.py --check`（多了 `FromBrowser::ViaBrowser`，`MESSAGES.md` 重新產生了）都過。

**情境**：這段改到視窗那一層（`window.rs`、`browser_window.rs`、`windowless.rs`）和情境的 harness，所以照 5b 跑：`python3 scripts/test.py scenarios`（thread 模式）155 次、`--gpu-process` 155 次，都過；`--window --gpu-process gpu-crash gpu-lost` 2 次都過，log 裡沒有退回 thread（`gpu-crash` 當掉一次，換了新的 GPU process）。退的那段在真視窗的情境到 5d。

### 第 5d 段（2026-12-21，macOS 26、Apple M4）

**做的時候定的細節**：

- 預設是 `shell::GPU_PROCESS_BY_DEFAULT`（`cfg!(target_os = "macos")`）。`main` 的 `gpu_process_to_start` 回 `VizRuns`：`InThisProcess`、`InGpuProcess`，和第三種 `FellBack`：沒給開關、要開視窗、`remote_layer_api_supported` 說少了什麼時，一開始就是 thread，原因在 log 起來之後記一行 warning（5c 的退回記 error：那是執行中壞了；這裡是這台 macOS 沒有那個 API，一開始就知道）。明確的 `--gpu-process` 照第 27 條以 2 結束。
- 啟動 machopo 的 cargo test 的 helper（`automation_pipe::gpu_process_unless_said`，`remote_debugging`、`webdriver` 的也用它）：測試自己沒說 Viz 在哪裡（`--gpu-process`、`--in-process-gpu`、`--single-process`）時加 `--gpu-process`，有平台視窗的只在 macOS 加（其他平台會以 2 結束）。直接起 machopo 的幾個測試寫明 `--gpu-process`；起不來的那個（第二個 machopo 被 profile 的鎖擋下）不加。真視窗的 pipe 測試照 `MACHOPO_GPU_PROCESS=0` 加 `--in-process-gpu`，`test.py scenarios --window --in-process-gpu` 才是 thread。
- `test.py`：`gpu_process_env(gpu_process, can_be_process)`，沒給選項而那種跑法有 GPU process 時設 `1`；沒有的（`--single-process`、Linux 和 Windows 的 `--window`）照 machopo 的預設、不設。`--gpu-process` 和 `--single-process` 一起給時 `scenarios` 和 wptrunner 的三個指令先擋下（machopo 也會拒絕，但 wptrunner 會跑完整輪才說）。
- 情境的 `window gpu=default`（第 55 條）：沒有平台視窗時 harness 照 `GPU_PROCESS_BY_DEFAULT` 給會退的 GPU process（machopo 執行檔），不管 `MACHOPO_GPU_PROCESS`；真視窗時不給 Viz 的開關。新的 `gpu-fallback` 情境：當掉三次，前兩次之後藍色方塊照樣動，第三次之後退回 thread，方塊照樣動、按鈕點得到。
- trace：GPU process 寫 `<檔名>.<pid>`，和 renderer 一樣，所以 `shell` 的 `trace` 測試照 `CrRendererMain` 認 renderer 的 trace，`hot_paths` 照 thread 的名字（GPU process 在 macOS 上的 thread 名字是截短的，`canonical_thread` 補回來）。GPU process 經過直連通道給 renderer 的 sink 的訊息之前沒有 `Send` 的 span、renderer 的 IO thread 收的沒有 `Receive`，補上：一個畫面的路兩種模式數得一樣（thread 模式是 Browser 的 `CompositorSender` 送的那一個）。經過 Browser 的（UI 的 sink、建不出直連通道的 renderer）不加：Browser 轉給 renderer 時有自己的 `Send`，加了會數兩次；UI 的 sink 在 thread 模式也沒有。一開始兩個都加了，mutation test 沒抓到經過 Browser 的那個，想過之後拿掉。
- `bench.py`：`common.GPU_PROCESS`（預設 `True`）和每個工具的 `--in-process-gpu`；`--against` 的版本 `--help` 沒有 `--in-process-gpu` 時不給（經過 stdin、stdout 的更舊的也不給）。記憶體的合計加上 GPU process 的（`memory_by_process` 的 `gpu`），讀不到時合計是空的；`renderer_traces` 改名 `child_traces`（GPU process 的也在裡面），讀 renderer 的地方照 pid 或 `CrRendererMain` 挑。報告寫明 Viz 在哪裡。
- 查到 `bench.py raster` 的第三張表從 Viz 拆成 `VizCompositorThread` 和 `CrGpuMain` 之後就一直是 0：上傳和畫都在 `CrGpuMain` 上，`Display::DrawAndSwap` 已經不在正式的路上。改讀 `CrGpuMain`（畫是 `CrGpuMain::DrawFrame`），加上 GPU process 的 IO thread（`FrameSinkChannel::OnMessage`）。`raster_test` 在 5c 上就因為這幾欄是 0 而失敗，它不在 CI 上，所以沒人發現。
- `raster_test` 的 `test_a_page_scrolled_and_resized` 偶爾是 3 條 thread 不是 2 條：一次只有一個 tile 的更新，compositor thread 自己 raster（`layer_tree_host_impl.rs`：「on the shared pool's threads if there are tiles for more than one」），報告照實算進去。改測試的預期（2 或 3），之後連跑 5 次都過。
- `tests/boundary/render-passes.toml` 拿掉 macOS 的預期失敗（Browser 的記憶體）：1,100 個 shared image 現在是 GPU process 的，不算 Browser 的。Windows 的那個是 thread 模式時量的，還沒在 Windows 上用 GPU process 跑過，註明了。
- `nightly.yml` 加 `in_process_gpu`（手動開始時）：情境、reftest、wdspec 加 `--in-process-gpu`。每天的照 `test.py` 的預設，是 GPU process。

**新的測試**：

- `shell`：`automation_pipe::told_nothing_viz_runs_where_the_platform_has_it`（什麼都不給，等 Viz 畫了一個 frame 再問：macOS 上有 GPU process，其他平台沒有）；`machopo` 的 `where_viz_runs` 加上預設的、視窗顯示不了時一開始就是 thread；`scenario::tests::window_settings` 加 `gpu=default`；`trace::a_renderer_process_writes_a_trace_of_its_own` 分辨 renderer 和 GPU process 的 trace、各有哪些 thread；`hot_paths::ten_frames`、`a_canvas_drawn_ten_frames` 的 GPU process 的那一份（訊息經過的 thread 和複製）。
- 情境 `gpu-fallback`（沒有平台視窗和真視窗）。
- `scripts/viz_mode_test.py`（`test.py` 的預設、真視窗只有 macOS、和 `--single-process` 一起擋下）；bench 的工具測試：`speedometer_test` 的開關、舊版本、Viz 的說明、記憶體的合計，`raster_test` 的兩種模式、GPU process 的 IO thread，`ipc_test` 的報告。

**Mutation test**（`mutants-stage5d.toml`，`test.py mutate --keep-going`）：第一輪 19 個抓到 18 個。沒抓到的是 GPU process 給 Browser 留著那一端的 sink 的訊息的 `Send`（`viz_main` 的 `client_over`）：`hot_paths` 的 renderer 都有直連通道，走不到。不是補測試，是把它拿掉（上面的 trace）；`client_of_renderer` 的 mutant 的位置跟著改，重跑抓到了。

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| macOS 上 machopo 自己的預設也是 thread | `shell` 的 `automation_pipe::told_nothing_viz_runs_where_the_platform_has_it` |
| 視窗顯示不了 GPU process 畫的時，預設的不啟動 | `machopo` 的 `where_viz_runs` |
| 視窗顯示不了 GPU process 畫的時，預設的照樣開 GPU process | 同上 |
| 情境的 `gpu=default` 讀成什麼都沒有 | `shell` 的 `scenario::tests` |
| 情境的預設的 GPU process 不退 | `python3 scripts/test.py scenarios gpu-fallback` |
| 真視窗的情境要預設的，卻給了那一輪的開關 | `python3 scripts/test.py scenarios --window gpu-fallback` |
| GPU process 給 renderer 的 sink 的訊息不在 trace 裡 | `shell` 的 `hot_paths::` |
| renderer 的 IO thread 從 GPU process 收的不在 trace 裡 | 同上 |
| `test.py` 讓 machopo 照自己的預設 | `scripts/viz_mode_test.py` |
| `test.py` 在每個平台的真視窗都要 GPU process | 同上 |
| `test.py` 讓 `--gpu-process` 和 `--single-process` 一起過 | 同上 |
| bench 的工具讓 machopo 照自己的預設 | `speedometer_test.py` 的 `SingleProcessTests` |
| bench 的工具給舊版本它不認得的開關 | 同上 |
| GPU process 的記憶體不算進合計 | `speedometer_test.py` 的 `MemoryTests` |
| 讀不到 GPU process 的記憶體時照樣有合計 | 同上 |
| raster 不讀 GPU process 的 IO thread | `raster_test.py` |
| raster 從 Viz 的 compositor thread 讀 GPU 的工作 | 同上 |
| raster 不給 machopo Viz 的開關 | 同上 |
| GPU process 給 Browser 留著那一端的 sink 的訊息不在 trace 裡 | 沒抓到，拿掉了（見上） |

沒做 mutation 的：預設退回時記的那一行 warning；`nightly.yml` 的 `in_process_gpu`（CI 手動開始時才走到）；`tests/boundary/render-passes.toml` 的預期（跑 `test.py boundary` 時看）。

**檢查**（第 5 階段做完，照整個階段的跑）：`cargo test --workspace --no-fail-fast` 71 組、8,771 個通過、2 個 ignored（改到的 crate：`protocol` 124 + 8 個（doctest）、`viz` 213 個、`renderer` 357 個、`browser` 363 + 472 個、`shell` 133 + 18 + 1,142 個）；`cargo clippy --workspace --all-targets -- -D warnings`；`cargo fmt --check`（第一次抓到三個測試檔的換行）；`sanity.py` 的 deps、spans、boundary、unsafe、tests、numerics、docs；`protocol_overview.py --check`（沒有新的訊息）；bench 的工具測試（`speedometer_test.py` 134 個、`blink_perf_test.py` 37 個、`raster_test.py` 13 個、`census_test.py` 5 個、`ipc_test.py` 27 個）、`viz_mode_test.py`、`wpt_expectations_test.py`，都過。

`python3 scripts/test.py reftest`（GPU process）都過，42 秒。`python3 scripts/test.py boundary`（`ci` profile，GPU process）84 個都照預期，`render-passes` 在 macOS 上通過（拿掉的預期失敗）。

WPT（`python3 scripts/test.py wpt uievents html/semantics/embedded-content/the-iframe-element`，GPU process，看 wptrunner 那條路）：399 個結果裡 19 個不照預期，都在 `the-iframe-element`：13 個 subtest 和 2 個 test 非預期通過（popup 逃出 sandbox、sandbox 裡的下載），2 個 test 和它們的 subtest 預期 FAIL 卻逾時（`iframe_sandbox_allow_top_navigation_by_user_activation_with_user_gesture`、`iframe_sandbox_navigation_download_allow_downloads.sub.tentative` 的 `<object>`）。同樣九個用 `--in-process-gpu` 重跑，19 個一模一樣，和 Viz 在哪裡無關：它們的 `.ini` 是 sandbox 和跨 renderer 的 WebDriver 那時寫的，之後做了 popup 和下載沒有跟著跑這個目錄。這段沒有改，留給之後。

**情境**：這段改到情境的 harness（`scenario.rs`、`tests/scenarios.rs`）和 `test.py` 的預設，所以三種都跑：`python3 scripts/test.py scenarios`（現在沒給選項就是 GPU process）157 次、`--in-process-gpu` 157 次、`--window`（macOS 上是 GPU process）118 次，都過。真視窗的 `gpu-fallback` 的 log 裡前兩次當掉換了新的 GPU process，第三次記了「none is started again; Viz runs in the browser's process from now on」，之後的截圖有頁面、按鈕點到了（「Clicked 1 time」）。

**量測**：

- `shell` 的整合測試大多改用 GPU process 之後的時間（`cargo test -q -p shell --test it`，連跑三次，沒有別的東西在編，libtest 的 `finished in`）：29.07、29.09、29.17 秒；5c 的 commit 在另一個 worktree（自己的 `target/`）上 29.11、28.88、28.85 秒。中位數多 0.2 秒（0.7%），差不多一樣：測試的時間多半在等頁面，GPU process 啟動只多 1 ms 左右（下一條）。第三次有一個失敗，是已知的 `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths`（`open profile 2: InUse`）；5c 的 commit 那邊第一次也有一個失敗，`web_animations::a_replaced_animation_is_removed`，單獨跑過，這段沒有查。
- 啟動到 Viz 畫出第一個 frame（`perf` profile、headless，從啟動到 `Machopo.captureWindow` 回答，兩種輪流各 10 次）：GPU process 的中位數 96 ms（96 到 98，第一次之外），thread 的 95 ms（95 到 99）；結束（`Browser.close` 到 process 結束）都是 11 ms。GPU process 的第一次是 2,567 ms：剛編好的執行檔第一次執行。把執行檔複製到新的地方、先用 thread 跑，第一次一樣是 2,458 ms，之後的 GPU process 97 ms，所以是 macOS 第一次執行一個新的執行檔，和 GPU process 無關。
- 第 57 條的兩個 benchmark 記在 Speedometer 量測工具那份 RFC 的 `progress.md`（`rfcs/0012-speedometer/progress.md` 的「量測的紀錄」，2026-12-21 的那一筆）。兩種一樣的：`ipc` 的兩個 canvas 的 case 每個畫面的時間（25.2、16.7 ms，這台讀不到 CPU 時間），`raster` 的 renderer 的 raster、tile 送到 GPU 和 frame 到 Viz 的時間。不一樣的：frame 的訊息從 Browser 的 IO thread 搬到 GPU process 的 IO thread；Viz 畫一個 frame 每次多 0.1 到 1.5 ms，是 GPU process 的 presenter 每個 frame 的 `CATransaction::flush()`（兩邊的 presenter 只差這件事）。量的時候查到 `raster` 的報告最後一欄「To the screen」只量到 Viz 把 frame 交給 `CrGpuMain`，`docs/benchmarks.md` 照實改了說明，工具沒改。

### 第 6a 段（2026-12-21，Fedora 45、kernel 7.3.9、AMD Radeon 890M（RADV，Mesa 26.3.2）、GNOME 的 Wayland（mutter 51.2）、24 個 CPU）

第 6 階段開始時定的：分成六段（`README.md` 的「分階段」）；X11 不做（已決定的事項第 58 條）。這一段沒有要定的設計。

**做的時候定的細節**：

- watchdog 看機器睡過沒有（第 52 條留下的）：`gpu_watchdog.rs` 的 `CountsSleep` 是一個算睡眠的時鐘的讀數，macOS 上照舊是 `ipc::TimeTicks`，Linux 上是 `CLOCK_BOOTTIME`（`rustix` 的 `clock_gettime`），和 `Instant` 比。這台開機之後睡過：`CLOCK_BOOTTIME` 比 `CLOCK_MONOTONIC` 多 5,000 秒，所以兩個時鐘在這裡真的差在睡眠。Windows 照舊（兩個都算，睡過是晚到的一次）。
- 只在 Linux 上有的兩個編譯警告（5d 在 macOS 上做的，Linux 上的 clippy 會因為 `-D warnings` 失敗）：`shell` 的 `window.rs` 的 `GpuOutput` 只有 macOS 用到（import 加 `cfg`），`App::gpu_process` 在 macOS 之外沒有人讀（帶理由的 `expect(dead_code)`，Linux 的視窗用 GPU process 時拿掉）。
- `crates/browser/fuzz/Cargo.lock` 落後 workspace（別的機器的改動加了 `serde`、拿掉 `xml5ever`），跑 fuzzer 時 cargo 自己更新了。

**新的測試**：`viz` 的 `gpu_watchdog::the_clock_that_counts_sleep_keeps_instants_time_while_the_machine_is_awake`（機器醒著時算睡眠的時鐘和 `Instant` 走得一樣，往回量是 0）。

**Mutation test**（`mutants-stage6a.toml`，`test.py mutate --keep-going`）：3 個抓到 2 個。

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| 兩個讀數相減的方向反過來 | `viz` 的 `gpu_watchdog::the_clock_that_counts_sleep…` |
| 讀數只留整秒 | 同上 |
| Linux 上讀的是 `CLOCK_MONOTONIC`（機器睡著時不走） | 沒抓到：機器醒著時兩個時鐘走得一樣，測試不能讓機器睡。記在 `docs/test-gaps.md`（手動確認） |

**第 1、2、5 階段的測試在 Linux 上**（都是這台的 RADV，除非另外寫）：

- `cargo test -p ipc -p protocol -p viz -p viz_platform -p compositor -p renderer -p browser -p shell`：都通過（`browser` 364 + 475 個、`compositor` 245 個、`ipc` 114 + 183 個、`protocol` 124 + 25 + 8 個（doctest）、`renderer` 369 個、`shell` 136 + 18 + 1,145 個、`viz` 213 個（加了新的那個之後 214 個）、`viz_platform` 42 個）。`browser` 的 `gpu_process::` 8 個用真的 GPU process。
- 情境（`python3 scripts/test.py scenarios`，沒有平台視窗）：GPU process 和 `--in-process-gpu` 各 162 次，都過。
- reftest（`python3 scripts/test.py reftest`）：168 個，兩種模式都沒有不照預期的。
- WPT（`python3 scripts/test.py wpt css/css-transforms uievents pointerevents html/semantics/embedded-content/the-iframe-element`）：7,389 個檢查，兩種模式各 17 個不照預期，逐條一樣，都在 `the-iframe-element`（popup 逃出 sandbox、sandbox 裡的下載的非預期通過，和 `iframe_sandbox_navigation_download_allow_downloads.sub.tentative` 的 `<object>` 逾時），是 5d 在 macOS 上記的那一批，和 Viz 在哪裡無關。兩種模式都是 1 分 6 秒。
- process 邊界的壓力測試（`python3 scripts/test.py boundary`，`ci` profile，GPU process）：84 個都照預期，13 分 21 秒（含第一次編 `ci`）；`--explore 20`：20 個 seed 都過。
- fuzzer（`python3 scripts/test.py browser fuzz --side-by-side`，四個各 5 分鐘）：沒有失敗（`renderer_message` 137,954 次、`compromised_renderer` 48,798 次、`gpu_message` 238,295 次、`renderer_to_gpu` 199,354 次）。
- `scripts/viz_mode_test.py` 4 個、`wpt_expectations_test.py` 10 個、bench 的 `ipc_test.py` 27 個、`census_test.py` 5 個，都過。

**檢查**（改完之後）：`cargo test -p viz -p shell`（`viz` 214 個、`shell` 136 + 18 + 1,145 個，都通過）；`cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 的 deps、spans、boundary、tla、unsafe、tests、numerics、docs。`cargo test --workspace` 留到整個第 6 階段做完。

**量測**：

- 啟動到 Viz 畫出第一個 frame（debug 的執行檔、headless，從啟動到 `Machopo.captureWindow` 回答，兩種輪流各 10 次的中位數）：RADV 上 GPU process 66 ms、thread 62 ms，結束都是 16 ms；llvmpipe、4 個 CPU 上 84 和 78 ms，結束 33 和 17 ms。GPU process 自己到第一個 frame 用的 CPU：RADV 上 user 45 ms、sys 30 ms，14 條 thread，RSS 116 MiB；llvmpipe 上 65 和 30 ms，19 條 thread，139 MiB。
- **CI 的條件**（第 21 條留下的；`MACHOPO_GPU_ADAPTER=cpu` 是 llvmpipe，`taskset -c 0-3` 給 4 個 CPU，兩種輪流各三次）：情境 thread 42.7、40.5、40.1 秒，GPU process 48.2、48.6、48.3 秒（多 19%）；reftest thread 13.5、13.5、13.5 秒，GPU process 14.0、14.0、14.0 秒（多 3%）。都沒有失敗。第 21 條不變，不加上限。
- **情境在 process 模式比較慢的原因**（`perf record` 照 thread 和 dso 分，和暫時加的計時：每個 frame 的時間、每個情境的啟動、步驟、結束，量完拿掉了）：
  1. 每個情境起一個、收一個 GPU process，thread 模式下 162 個情境的 Viz 都在同一個測試 process 裡，驅動只載入一次。RADV、不限 CPU 時每個情境的中位數：啟動（`windowless::start` 回來）從 2 ms 變 38 ms，步驟從 541 到 553 ms 變 591 到 596 ms，結束從 14 到 15 ms 變 23 ms；162 個加起來多約 20 秒，四個同時跑，所以整輪多約 5 秒（28.9 對 34.2 秒）。Viz 從第一個 frame 到最後一個的時間兩種一樣（中位數 0.48 到 0.52 秒對 0.48 到 0.49 秒），多的都在第一個 frame 之前和結束時。系統時間從 5 秒變 22 秒。
  2. 只在 llvmpipe 上：thread 模式下整個測試 process 只有 4 條 llvmpipe 的 rasterizer thread（它的 thread 池是一個 process 一份，同時跑的四個情境共用），process 模式每個 GPU process 各有 4 條（163 個 process、641 條）。4 個 CPU 時 process 模式在一樣長的時間裡畫了 5,511 個 frame（每秒 27.0 個），thread 模式 4,558 個（每秒 23.7 個）：多 21%，和多出來的 CPU 週期（`perf` 的 439 對 530，多 21%，其中 llvmpipe 的 thread 占多出來的八成）一樣多。thread 模式不是比較快，是共用的 thread 池畫不完、掉的 frame 比較多。
  - 兩件都是測試的跑法造成的（一個情境一個瀏覽器、軟體的 rasterizer），和 Linux 的視窗還沒接上無關，接上之後也不會變。一個 machopo 只起一次 GPU process，多的是上一條的 4 到 6 ms。reftest 和 WPT 的 wptrunner 重用瀏覽器，所以幾乎沒差。

### 第 6b 段的原型（2026-12-21，同一台：Fedora 45、kernel 7.3.9、AMD Radeon 890M（RADV，Mesa 26.3.2）、GNOME 的 Wayland（mutter 51.2）、2256×1504 的螢幕、scale 約 1.33、60 Hz）

原型的程式和怎麼重跑在 `prototype/README.md` 的第二節，七題的答案在 `details.md` 的「Wayland 的交畫面」最後的「原型的答案」。都是 `dev` 的 build（`target/debug`，開了最佳化）；thread 模式是 `--in-process-gpu`，process 模式是 `--gpu-process`；沒說的是 RADV、同步方式 (a)（等那次 submit 做完）、VSync 由 Browser 轉送。原型的 branch（`0250-prototype-wayland`）存成 `prototype/wayland.patch` 之後刪掉了（第 61 條）。

**畫面**（screenshot portal 截整個螢幕、只留下視窗那一塊在本機看，沒有放進 repo）：RADV 帶 DCC 的（`0x2000000104abb04`，2 個 plane）、sync_file、llvmpipe 的 LINEAR（一行對齊 256 bytes 之後）、GPU process 當掉又重開之後，`anim.html` 都對：藍色在左上、綠色在視窗右下、紅色方塊在動。log 裡沒有協定的錯誤，llvmpipe 沒有對齊的那次除外（`details.md` 的第 5 題）。

**thread 模式交給 compositor 的是什麼**（2026-12-21 加量：`0250` 的 build，`WAYLAND_DEBUG=1` 跑 `--in-process-gpu` 的 `anim.html` 6 秒）：wgpu 的 swapchain 由 Mesa 的 Vulkan WSI 做，它也是用 Vulkan 配置 dmabuf、`create_immed` 成 `wl_buffer`：4 個，XRGB8888，modifier 也是 `0x2000000104abb04`，兩個 plane 的 stride 5632、1536 和第二個 plane 的 offset 5767168 都和原型的一樣。不一樣的是它向 compositor 要了這個 surface 的 feedback（`get_surface_feedback`；這次的 tranche 都沒有 scanout 的旗標），同步用 compositor 的 explicit sync（`wp_linux_drm_syncobj_v1`，每個 frame 一個 acquire point 和一個 release point）。

**交一個 frame 要多久**（`prototype/anim_cpu_linux.py`：`anim.html` 跑 20 秒；`PROTO_FRAME` 的 `drawn`（presenter 拿到 Viz 畫好的 frame）到 `committed`（視窗的 surface commit 了它），ms；每種 3 次）：

| | thread 模式 | process 模式 (a) 等 | process 模式 (b) sync_file |
| --- | --- | --- | --- |
| p50 | 0.116、0.119、0.117 | 1.091、1.129、1.067 | 0.104、0.106、0.149 |
| p99 | 0.347、0.363、0.355 | 2.215、2.321、2.097 | 0.271、0.273、0.389 |
| 最大 | 0.461、0.588、0.564 | 3.331、3.381、2.951 | 0.437、0.342、0.523 |
| `CrGpuMain` 每個 frame 等的（平均，µs） | — | 978、1,052、980 | 8、8、11 |

(a) 的時間幾乎都是等 GPU 畫完那個 frame；(b) 每個 frame 多的是建一個 semaphore、匯出 sync_file、一次 ioctl。

**CPU**（同一組，一個 core 的 %，每秒都是 59.9 或 60.0 個 frame）：

| | Browser | GPU process | renderer | 共 |
| --- | --- | --- | --- | --- |
| thread 模式 | 8.9、9.0、9.0 | — | 7.7、7.7、7.9 | 16.6、16.7、16.9 |
| process 模式 (a) | 1.8、1.7、1.7 | 6.5、6.4、6.4 | 7.3、7.2、7.1 | 15.7、15.3、15.3 |
| process 模式 (b) | 1.6、1.6、1.8 | 6.4、6.5、7.4 | 7.0、7.1、7.5 | 15.0、15.2、16.7 |
| (b)、VSync 由 Browser 轉送（和下一列輪流） | 1.9、1.8 | 7.5、7.6 | 7.6、7.7 | 17.0、17.2 |
| (b)、GPU process 自己用 60 Hz 的計時器 | 0.9、1.5、1.3 | 5.5、7.9、6.8 | 5.4、8.0、6.8 | 11.9、17.4、14.9 |

同一種跑法前後差到 3 個百分點，轉送和計時器的差在這之內；Browser 那一欄計時器一直比較少。

**buffer**（同一組，process 模式的 11 次）：從 `Present` 到 `Released` 回到 GPU process 平均 31.7 到 32.9 ms、最多 52 ms；建了第 3 個 buffer 的只有 1 次，等 buffer 回來的 0 次，跳過的 frame 0 個。下次畫進同一個 buffer 之前在 `CrGpuMain` 上等 compositor 讀完（`DMA_BUF_IOCTL_EXPORT_SYNC_FILE` 加 `poll`）：每 5 秒共 3 到 158 ms，也就是每個 frame 平均 10 到 530 µs，同一種跑法也差很多。

**同步看不看得出錯**：送出 `Present` 時 dmabuf 上有沒有還沒好的 write fence（`EXPORT_SYNC_FILE` 讀的，再 `poll` 0 秒）：(b) 每次都有（是自己掛的），不同步的對照組（`MACHOPO_PROTO_SYNC_NONE`）也每次都有，llvmpipe 的 (a) 0 次（它的 submit 回來時已經畫完）。每個 frame 換一種底色（紅、綠、藍輪流）的頁面截 12 張，看內容的那一塊是不是只有一種顏色：不同步的對照組也都只有一種。想讓 GPU 慢一點再試：疊 12 層 `filter: blur()` 的頁面每秒只畫 1.4 個 frame，慢的是 renderer；疊 300 層半透明合成層的每秒 8 個，GPU 每個 frame 還是只要 1.1 到 1.5 ms。所以這台看不出不同步會怎樣。

**改大小**（`prototype/drive_resize.py`，和第 3b 段一樣：800×600 分 40 步拉到 1400×1000 再縮回來，每步隔 16 ms，3 輪；兩種模式輪流各 3 次。原型在 Wayland 上 `setWindowBounds` 立刻生效、沒有 `Resized` 的那條路也記 `asked`；腳本原本的算法在某個大小這一輪沒畫出來時會配到下一輪同樣大小的 frame，這裡改算 100 ms 內畫出那個大小的 frame 才算）：

| | thread 模式 | process 模式 |
| --- | --- | --- |
| 100 ms 內畫出那個大小的 | 70/243、69/243、72/242 | 240/242、239/242、240/242 |
| 從視窗的新大小到那個大小的 frame commit，p50（ms，畫出來的那些） | 15.8、14.3、15.6 | 11.1、11.6、11.8 |
| 同上，p90 | 20.9、21.9、22.2 | 18.1、17.8、17.9 |
| 同上，最大 | 54.6、44.4、85.1 | 23.3、22.7、21.4 |
| 改大小時每秒畫幾個 frame（每輪） | 31、33、24；30、36、29；27、30、28 | 61、63、63；62、62、60；63、62、60 |
| 到 presenter 收到新的大小，p50（ms） | 1.9（第 1 次） | 2.0（第 1 次） |

thread 模式每秒少一半以上的 frame 是現在 Linux 的 thread 模式本來就有的（原型只加了 log），原因沒有量，推論是每換一個大小 wgpu 重設 surface、Mesa 的 WSI 重建 swapchain。process 模式換大小時多配一個新大小的 buffer（配置、匯出、Browser 匯入），量不出代價。

**GPU process 當掉**（`about:gpucrash`，從 automation pipe 開）：當掉前最後一個 frame 的 commit 在 48.407 秒，`about:gpucrash` 在 48.413 秒，Browser 在那之後 5 ms 知道 GPU process 沒了、9 ms 開了新的，新的第一個 frame 的 commit 在 48.483 秒：畫面停在舊的 frame 76 ms。之後每 5 秒 299 個 frame，截圖對。

**llvmpipe**：沒有對齊的那次，Browser 一 `create_immed` 就收到協定錯誤 7、整條 Wayland 的連線斷了，視窗沒了、machopo 以 1 結束（`event loop: Exit Failure: 1`）。對齊之後每 5 秒 297 到 301 個 frame，(a) 每個 frame 等 17 到 18 µs（llvmpipe 的 submit 回來時已經畫完），buffer 從 `Present` 到放回來平均 28 ms。

**沒量的**：用手拖視窗改大小（compositor 送 configure 的那條路）；120 Hz 的螢幕；換 scale 不同的螢幕；換深淺色（原型的 backdrop 不跟著換）；NVIDIA、Intel 的驅動；有沒有 tearing 要錄螢幕才看得到；GPU process 的 sandbox 裡要放行什麼（6e）；device lost。

### 第 6c 段（2026-12-21，同一台：Fedora 45、kernel 7.3.9、24 個 CPU）

開始時定的：已決定的事項第 63、64、65 條。

**做的時候定的細節**：

- child 交的是新的值型別 `ipc::platform_handle::PlatformHandle`，不是 `ReadOnlyFile`（第 63 條改了，理由寫在那裡）。和 `ReadOnlyFile` 一樣經過 codec 的 newtype 名字和 thread-local 交接，但名字和 thread-local 都是自己的；沒有 map 或讀它的方法，只有 `AsFd` 和轉成 `OwnedFd`（macOS 和 Linux）。
- 權限是 `Config::child_attaches_platform_handles`（兩端設一樣的值），平台再用常數 `Platform::CHILD_ATTACHES_PLATFORM_HANDLES` 說它讓不讓（Linux 和 `local` 是 `true`，macOS 和 Windows 是 `false`）。兩個都是 `true` 時，端點把 child 當成能附 handle 的一端交給 core（core 的 `Decoder` 沒改），收到的是哪一種由端點分。
- 收的一端加了三道檢查，原本靠「child 附不了 handle」擋的：值說是 `ReadOnlyFile`（`Arriving::file`）、通道的一端（`Arriving::end`）的，和帶 handle 的核心訊息（`Granted`、`RingGranted`、`LaneGranted`，`control` 的開頭），都只收能附 handle 的一端的，否則是 `Rejected`。
- `frame` fuzzer 沒改（第 65 條改了）：core 把這種 child 當成能附的一端，它本來就跑能附的對端。
- 每個端點的 `Config` 多一個欄位：`ipc` 的測試、`protocol` 的三條通道（都是 `false`，GPU 的在 6d 打開），和已經做完的 RFC 0246 的 `latency` 量測程式（只補欄位，讓它編得過）。

**新的測試**：`crates/ipc/tests/it/platform_handle_in_message.rs` 10 個（codec 3 個、接在 `local` 上手動推的端點 5 個、跨 process 的 1 個和它的 child）；`endpoint_fuzz` 每個輸入多跑一次讓 child 附 `PlatformHandle` 的通道（child 附的 handle 多了檔案；host 交上去的值裡不能有 child 給的檔案或通道的一端），`seeds_run` 多五個 seed。

**Mutation test**（`mutants-stage6c.toml`，`test.py mutate --keep-going`，在 16 GiB 的 cgroup 裡）：18 個抓到 17 個。

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| 收 child 給的 `ReadOnlyFile` | `what_a_child_attaches_is_a_platform_handle_or_its_channel_is_over`、`endpoint_fuzz::seeds_run` |
| 收 child 給的通道的一端 | 同上兩個 |
| 收 child 的帶 region 的核心訊息 | `what_a_child_attaches_…` |
| 從任何對端收 `PlatformHandle` | `a_host_that_doesnt_take_them_closes_its_channel` |
| 只從能附 handle 的一端收 `PlatformHandle` | `a_child_that_may_gives_its_host_…`、`what_a_child_attaches_…`、跨 process 的 `a_child_gives_its_host_a_platform_handle_…` |
| 只有能附 handle 的一端附得上 `PlatformHandle` | `a_child_that_may_gives_its_host_…`、`a_host_that_doesnt_take_them_…`、跨 process 的 |
| core 不讓 child 附 | 同上 |
| core 不讓 host 收 child 的 | `a_child_that_may_gives_its_host_…`、`what_a_child_attaches_…`、跨 process 的 |
| 只看平台的常數、不看設定 | `a_child_that_may_not_attaches_none`、`a_host_that_doesnt_take_them_…` |
| `local` 不讓 child 附 | `a_child_that_may_gives_its_host_…`、`a_host_that_doesnt_take_them_…`、`what_a_child_attaches_…` |
| Linux 不讓 child 附 | 跨 process 的 `a_child_gives_its_host_a_platform_handle_…` |
| codec 把它當成檔案附上 | `a_platform_handle_goes_as_which_handle_it_is_…` 等 4 個 |
| codec 把它當成檔案拿 | `a_file_isnt_read_as_a_platform_handle_nor_one_as_a_file` 等 5 個 |
| codec 經過檔案的 thread-local 交給值 | `a_platform_handle_goes_as_which_handle_it_is_…` 等 5 個 |
| 序列化時說自己是檔案 | `a_file_isnt_read_as_a_platform_handle_…` 等 6 個 |
| 解碼時要的是檔案 | `a_platform_handle_goes_as_which_handle_it_is_…` 等 5 個 |
| 別的序列化器拒絕之後 thread-local 不清 | `only_the_codec_sends_a_platform_handle_and_only_from_an_end_that_attaches` |
| 沒讓它附的通道上 child 也附得上 | 沒抓到：等價，core 照樣拒絕（`HandlesNotAllowed`，送的一方是 `Refused`）。和 `Placing::end` 的那一條一起記在 `docs/test-gaps.md` 的「等價、不用處理的 mutation」 |

沒做 mutation 的一行：codec 解碼之後清掉 thread-local（交給值之後再清一次）。只有用這個 crate 的私有名字、又不是 `PlatformHandle` 的值走得到，和檔案的同一行一樣。

**檢查**：

- `cargo test -p ipc -p protocol`：都通過（`ipc` 114 + 193 個、`protocol` 124 + 25 + 8 個）。
- `cargo clippy -p ipc -p protocol --all-targets -- -D warnings`、`cargo fmt --check`；`ipc` 和它的測試用 macOS（`aarch64-apple-darwin`）和 Windows（`x86_64-pc-windows-msvc`）的 target 跑 `cargo clippy --tests -- -D warnings`，編得過、沒有警告（沒有在那兩個平台上跑：交不過去由跨 process 的測試在那裡確認，等下次在那裡跑 `cargo test -p ipc`）。
- `sanity.py` 的 deps、spans、boundary、tla、unsafe、tests、numerics、docs。
- `python3 scripts/test.py ipc fuzz`（四個各 5 分鐘）：都沒有失敗（`endpoint` 1,774,665 次、`frame` 17,493,528 次、`pipe` 578,711 次、`region` 812,427 次）。
- Miri：這一段沒有 `unsafe` 的改動、沒有改到 `core`，新的測試要開檔案、不在 Miri 底下（和 `file_in_message` 一樣），所以 `test.py ipc miri` 只確認舊的路沒變：核心和 `data_pipe` 的 77 個通過（1 個照設計跳過）；端點的 77 個跑了 55 個、都通過，跑了 48 分鐘後停掉（照過去的紀錄整組要 1 到 2 小時，驗不到這一段改的東西）。
- `models`、`verus`、`tla` 沒跑：沒改到通道的佇列和鎖、region 的 pool 和 pipe 的 credit，和 TLA+ 模型描述的程式（`sanity.py tla` 過）。

### 第 6d 段（2026-12-21，同一台：Fedora 45、kernel 7.3.9、AMD Radeon 890M（RADV，Mesa 26.3.2）、GNOME 的 Wayland（mutter 51.2）、2256×1504、scale 約 1.33、60 Hz）

開始時定的：已決定的事項第 66 到 72 條（第 72 條是開始寫程式時補的）。

**做的時候定的細節**：

- 訊息：GPU 的通道打開 `child_attaches_platform_handles`（6c 留下的）。GPU process 對 Browser 多一種 `to_browser::PRESENTATION`（`PresentationMsg`：`CreateBuffer` 帶 dmabuf 的 `PlatformHandle`、大小、modifier、1 到 4 個 plane 的 offset 和 stride；`Present`；`DestroyBuffer`），Browser 對 GPU process 多一種 `to_gpu::PRESENTATION`（`BufferReleased`）。Browser 告訴 GPU process 的放在 `GpuOutput::Window` 的 `dmabuf`（compositor 的 GPU 的 PCI 位址、最多 32 個 modifier）；它讓 `GpuOutput` 大到 clippy 的 `large_enum_variant`，所以裝在 `Box` 裡，`GpuOutput` 和 `GpuInit` 不再是 `Copy`。
- 哪個 GPU process 說的：`browser::GpuPresentation::connect` 在每個 GPU process 啟動時（重開的也是）給一個號碼，它說的帶著號碼交給視窗那一半，舊號碼的不算；compositor 放掉的 buffer 只交給還是那個號碼的 GPU process（新的可能有同一個號碼的 buffer，compositor 還拿著）。`close()` 在 UI thread 上：結束、退回、一開始就起不來時。
- device：presenter 說它要的 device（`viz_platform::DeviceNeeds`：PCI 位址、能匯出 sync_file），`GpuContext` 照它選 adapter、開 device，共用的 device 只給要一樣的或什麼都不要的。wgpu-hal 不開 `VK_KHR_external_semaphore_fd`，用 `open_with_callback` 多開。原型用了 `QUEUE_FAMILY_FOREIGN_EXT` 但沒開 `VK_EXT_queue_family_foreign`：正式的程式一跑就在檢查 extension 時發現，也一起開。
- 同步（第 66、69 條）：每個 buffer 留兩個 semaphore（signal 和 wait）和它最後所在的 submission，重用和銷毀之前等那個 submission 做完（`device.poll` 帶 submission，上限 1 秒）。semaphore 在 `submit_lock` 裡交給 wgpu 的下一個 submit、submit 之後拿回來看有沒有被用掉；沒用掉或 ioctl 失敗時記一次 error，從此每個 frame 在 CPU 上等畫完（第 66 條的退路）。交給 compositor 時先在另一個 encoder 用 `transition_resources` 轉回 COLOR_TARGET，再把 COLOR_ATTACHMENT_OPTIMAL 轉 GENERAL、交給 `QUEUE_FAMILY_FOREIGN_EXT`；拿回時反過來，stage 是 ALL_COMMANDS。
- buffer：只有 LINEAR 時（GPU 不是 compositor 的那張）明定一行對齊 256 bytes，driver 不收時用清單的那種讓它自己選。三個都沒回來時跳過 frame，`BufferReleaser::released` 說要不要重畫（中間跳過了），GPU process 的 IO thread 照它送 `DisplayMsg::ForceRedraw`。
- 協定錯誤（compositor 不收 buffer）由 VSync 的 thread 記：它是讀 Wayland 事件、先看到連線斷掉的那一個（`log_protocol_error`）。
- 6d 的 Linux 只有 `--gpu-process`：照第 41 條不退，`gpu_process_window` 不給退回的路；退回移到 6f（`README.md` 的 6f 改了，理由寫在那裡）。
- 跑起來時找到的 bug：`DMA_BUF_MAGIC` 抄錯成 `0x444d4241`，正確的是 `0x444d4142`（`/usr/include/linux/magic.h`），Browser 把每個 buffer 都當成不是 dmabuf。錯誤的說明現在帶著 `f_type`。

**新的測試**：`viz_platform` 的 `linux::tests::a_gpu_processs_buffers_are_taken_by_the_compositor`（GPU process 那一半和 Browser 那一半在同一個 process 裡接上 compositor）、`a_gpu_processs_window_is_shown_and_its_buffers_come_back`（`MACHOPO_WINDOW_TESTS`，60 個 frame）、`dmabuf_host::tests` 的 7 個（`check_buffer` 收和拒、feedback 的解讀兩個、kernel 的版本、不是 dmabuf 的檔案、放掉的 buffer 只交給做它的 GPU process）、`dmabuf::tests` 的 2 個（LINEAR 的對齊、跳過 frame 之後回來的要重畫）；`protocol` 的 `gpu_channel::tests` 2 個（PCI 位址、modifier 的清單）；`viz` 的 `gpu_context::` 2 個（選 compositor 的 GPU、共用的 device 給誰）和 `viz_main::a_buffer_given_back_goes_to_the_presenter_and_may_redraw`；`browser` 的 `gpu_host::a_gpu_processs_buffers_are_shown_as_its_own`、`falling_back_closes_what_showed_the_gpu_processs_buffers`，`a_gpu_process_that_doesnt_start_falls_back_as_it_is_launched` 加上關掉的檢查。`gpu_message_fuzz` 的 GPU process 有一個什麼都收的視窗那一半（`Shows`）。

**Mutation test**（`mutants-stage6d.toml`，`test.py mutate --keep-going`，在 16 GiB 的 cgroup 裡）：42 個，第一輪抓到 37 個；沒抓到的 5 個，補了 4 個的測試之後抓到，1 個等價。

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| PCI 位址的 device 超過 31、function 超過 7、帶正負號的照樣讀；INVALID 和重複的 modifier 照樣告訴 GPU process | `protocol` 的 `gpu_channel::tests` 的兩個 |
| Browser 收大小是 0 或超過上限的、不在清單上的 modifier、超過 4 個 plane、stride 是 0、plane 超出 dmabuf、第一個 plane 的列超出 dmabuf、不是 dmabuf 的檔案 | `check_buffer` 的單元測試；不是 dmabuf 的那個另外是 `a_file_that_isnt_a_dmabuf_is_refused` 和 `a_gpu_processs_buffers_are_taken_by_the_compositor` |
| 號碼重複、第 4 個、destroy 過的可以顯示、舊號碼的 GPU process 說的照樣顯示 | `a_gpu_processs_buffers_are_taken_by_the_compositor` |
| 換了 GPU process 時舊的 buffer 留著 | 第一輪沒抓到：測試換的時候舊的只剩顯示中的那一個。補了：換之前多畫一個，確認只留顯示中的 |
| 顯示中的 buffer 一 destroy 就銷毀 | `a_gpu_processs_buffers_are_taken_by_the_compositor` |
| compositor 放掉的 buffer 交給下一個 GPU process | `a_buffer_given_back_goes_to_its_gpu_process_alone`（把交給誰抽成 `ReleaseTo::release` 才測得到） |
| feedback 讀別的 GPU 的 tranche、INVALID | `the_feedback_gives_xrgb8888s_layouts_on_the_main_device` |
| feedback 讀別的格式的 | 第一輪沒抓到：測試裡的 ARGB8888 和 XRGB8888 是同一個 modifier。補了：換成 XRGB8888 沒有的 |
| GPU process 配第 4 個、跳過 frame 之後不要重畫、LINEAR 不對齊 | `a_gpu_processs_buffers_are_taken_by_the_compositor`、`dmabuf::tests` 的兩個 |
| Wayland 的 VSync 不能轉送、轉送了還留在 Browser | `a_gpu_processs_window_is_shown_and_its_buffers_come_back` |
| PCI 位址對上 CPU 的 adapter、不先選 compositor 的 GPU；共用的 device 給什麼都要、只給什麼都不要的 | `gpu_context::the_gpu_that_shows_the_window_is_taken_first`、`a_device_serves_a_window_that_needs_nothing_or_what_it_was_made_for`（`serves` 抽成函式才測得到） |
| GPU process 跳過 frame 之後回來的不要 Viz 重畫 | `viz_main::a_buffer_given_back_goes_to_the_presenter_and_may_redraw` |
| Browser 收視窗那一半不收的、Viz 失敗之後的、不帶號碼；結束和退回時不關 | `gpu_host::a_gpu_processs_buffers_are_shown_as_its_own`、`falling_back_closes_what_showed_the_gpu_processs_buffers` |
| 一開始就起不來時不關 | 第一輪沒抓到：補在 `a_gpu_process_that_doesnt_start_falls_back_as_it_is_launched` |
| Browser 不把放掉的 buffer 告訴 GPU process | 第一輪沒抓到：用的情境 `wheel` 不看畫面。換成 `canvas-animation`（`test.py scenarios --window --gpu-process`），它等新的 frame：「no frame showing the page was drawn」 |
| Linux 的視窗一律說顯示不了 | `shell` 的 `where_viz_runs`（Linux 上改成和 `dmabuf_presentation_supported` 一樣；在沒有 Wayland 的機器上兩邊都是錯，抓不到） |
| 沒有 plane 的 buffer 照樣收 | 等價：下一個檢查（第一個 plane 的結尾）照樣拒絕。記在 `docs/test-gaps.md` 的「等價、不用處理的 mutation」 |

沒做 mutation 的：sync_file 和 semaphore 的每一步、queue family 的交出和拿回（畫面多半照樣對，記在 `docs/test-gaps.md`，只靠審查）；GPU 不是 compositor 那張時只用 LINEAR（這台只有一張 GPU，用 lavapipe 手動看過，下面）；`close()` 清掉往 GPU process 的路（之後送的本來就沒人收）。

**檢查**：

- `cargo test -p viz_platform -p protocol -p viz -p browser -p shell`：都通過（`viz_platform` 53 個，加 `MACHOPO_WINDOW_TESTS=1` 時 `linux::` 33 個都過；`protocol` 126 + 25 + 8 個；`viz` 217 個；`browser` 366 + 475 個；`shell` 136 + 18 + 1,145 個）。
- `cargo clippy --workspace --all-targets -- -D warnings`、`cargo fmt --check`；`viz_platform`、`viz`、`protocol` 用 macOS（`aarch64-apple-darwin`）和 Windows（`x86_64-pc-windows-msvc`）的 target 跑 `cargo clippy --all-targets -- -D warnings`（找到 macOS 的 `remote_layer` 測試漏改的 `present` 參數，修了）。`browser` 和 `shell` 在 Linux 上編不出那兩個 target（sqlite 和 aws-lc 的 C），`shell` 的 `window.rs` 的 `cfg` 用讀的。
- `sanity.py` 的 deps、spans、boundary、tla、unsafe、tests、numerics、docs（boundary 抓到 Linux 測試裡兩個沒有上限的 channel，改成有上限的）；`scripts/viz_mode_test.py`。
- 真視窗的情境：`python3 scripts/test.py scenarios --window --gpu-process` 123 次都過，`pipe --window`、`platform --window` 也過，122 份的 log 有 `drawing a Wayland window into dmabufs`（`gpu-fallback` 是 Viz 為 thread 時什麼都不做的那份）；`python3 scripts/test.py scenarios --window`（thread 模式，視窗那一層改了）123 次都過。
- `python3 scripts/test.py browser fuzz --side-by-side`（四個各 5 分鐘）：沒有失敗（`renderer_message` 165,279 次、`compromised_renderer` 50,356 次、`gpu_message` 254,754 次、`renderer_to_gpu` 226,669 次）。`crates/browser/fuzz/Cargo.lock` 跟著多了 `ash`。
- 手動：`machopo --gpu-process` 開 `prototype/anim.html`，用 screenshot portal 截整個螢幕、只留下視窗那一塊在本機看（沒有放進 repo，整張截完就刪）：工具列和頁面都在，藍色方塊在頁面左上、寬 53 px（40 CSS px 乘 1.33），綠色在視窗右下，紅色方塊在動。log：RADV、`on_compositors=true`、8 個 modifier，buffer 是 `0x2000000104abb04`、2 個 plane，frame callback 帶 VSync，沒有錯誤。`MACHOPO_GPU_ADAPTER=cpu`（lavapipe）：`on_compositors=false`、只有 LINEAR，一行 5,632 bytes（1,365 × 4 對齊到 256），compositor 收下、沒有協定錯誤，sync_file 也放得上。
- 人開視窗確認（2026-12-21，使用者）：`machopo --gpu-process` 拖拉視窗邊緣改大小沒有問題，和 `--in-process-gpu` 看起來一樣（`docs/test-gaps.md` 的「只做過手動確認」裡「順不順」的那一列）。
- 沒做：`cargo test --workspace` 留到整個第 6 階段做完。

**留給之後的**：Linux 的視窗退回 thread 模式在 6f（上面）；GPU 不是 compositor 那張時的真實機器（兩張 GPU）沒有試過；Vulkan 的 validation layer 這台沒裝，`linux::tests` 沒在它底下跑過（記在 `docs/test-gaps.md`）。

### 第 6e1 段（2026-12-21，同一台：Fedora 45、kernel 7.3.9（Landlock ABI 11）、24 個 CPU）

開始時定的：已決定的事項第 78 條。

**`sunaba`**（`main` 的 `935fd57`，0.1.3：只加 API）：`Policy::multi_threaded()`，有別的 thread 在跑時也進得了。`enter` 對這種 policy 只裝 `SIGSYS` 的 handler 和 seccomp 的 filter，每個 filter 都用 `seccompiler::apply_filter_all_threads`（`SECCOMP_FILTER_FLAG_TSYNC`）裝到每一條 thread；讀路徑或 chroot 的拒絕（`Error::Policy`）。probe 加 `earlier ATTEMPT...`：在 `probe::start_earlier_thread()` 進 sandbox 之前起的 thread（名字 `sunaba-earlier`）上試；`sunaba_probe` 的 `--thread-first` 改成起這條 thread，加 `--multi-threaded`。README、`docs/soundness.md`（承諾、「沒有承諾的」的 Other threads 和這種 policy 的檔案與 capability、順序、測試檢查什麼、審查清單）、`docs/testing.md`（kernel 不肯同步 thread 時的錯誤只靠審查）跟著改。

**做的時候定的細節**：

- 進的時候不做的事和理由寫在 `enter_multi_threaded` 和 soundness.md：不先讀時區（glibc 第一次被問時讀，`tzset` 不是給多條 thread 的）、不 chroot、不丟 capability（每條 thread 自己的；沒有 capability 起的 process 每條都沒有）、不用 Landlock（Linux 7.0 之前不能套到每條 thread）。kernel 在 TSYNC 時把呼叫的 thread 的 `no_new_privs` 一起給別的 thread（測試在先起的 thread 上看到 `NoNewPrivs: 1`）。
- 檔案只靠 system call 擋：policy 讓 `openat` 失敗就什麼都開不了；允許 `openat` 時任何檔案都讀得到，這個界線寫成測試（`a_multi_threaded_policy_closes_files_by_its_system_calls_alone`）。
- `start_earlier_thread` 等那條 thread 跑起來（有名字）才回來，測試在它上面讀 `/proc/thread-self/comm` 確認 `earlier` 真的在那條 thread 上試。

**新的測試**（`sunaba` 的 `tests/it/linux.rs`）：`a_multi_threaded_policy_holds_a_thread_that_was_already_running`（在呼叫的 thread、先起的 thread、之後起的 thread 上：`openat` 失敗的 policy 讀不到檔案，沒列的 `socket` 讓 process 因 `SIGSYS` 結束、stderr 說是 `socket`；`Seccomp: 2`、`Seccomp_filters: 2`、`NoNewPrivs: 1`；`earlier` 的 `comm` 是 `sunaba-earlier`）、`a_multi_threaded_policy_closes_files_by_its_system_calls_alone`、`a_multi_threaded_policy_reads_no_path_and_doesnt_chroot`。

**Mutation test**（`mutants-stage6e1.toml`，`test.py mutate`，在 16 GiB 的 cgroup 裡）：9 個都抓到（一個 mutant 第一次自己寫錯編不過，改好之後單獨跑三次都抓到）。

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| `multi_threaded` 的 policy 照一條 thread 的進（`Error::Threads`） | `a_multi_threaded_policy_holds_a_thread_that_was_already_running` |
| filter 只裝在呼叫的 thread（拿掉 TSYNC） | 同上（先起的 thread 讀得到檔案、開得了 socket） |
| 只裝最後一個 filter（讓 call 失敗的那些沒裝） | 同上 |
| 讀路徑的照樣進、chroot 的照樣進 | `a_multi_threaded_policy_reads_no_path_and_doesnt_chroot` |
| 沒裝 `SIGSYS` 的 handler | `a_multi_threaded_policy_holds_a_thread_that_was_already_running`（stderr 沒有那一行） |
| probe 的 `earlier` 在呼叫的 thread 上試 | 同上（`comm` 不對） |
| `--thread-first` 沒起 thread | 同上 |
| 不等先起的 thread 有名字就進 | 同上 |

**檢查**：`sunaba` 在 Linux 上：`cargo test`、`cargo test --no-default-features`、clippy（帶和不帶預設的 feature，`-D warnings`）、`cargo fmt --check`、`sanity.py` 的 unsafe、tests、numerics。commit 之後 `cargo publish --dry-run` 過了；push 之後 CI 在 Linux、macOS、Windows 和 lint 都過（macOS 的 job 第一次在裝 toolchain 時被 GitHub 取消、沒有 log，重跑就過了），2026-12-21 發 0.1.3 到 crates.io（使用者要求的），打 `v0.1.3` 的 tag 並 push。

### 第 6e2 段（2026-12-21，同一台：Fedora 45、kernel 7.3.9、AMD Radeon 890M（RADV，Mesa 26.3.2）、GNOME 的 Wayland（mutter 51.2）、24 個 CPU）

開始時定的：已決定的事項第 73 到 77 條（第 78 條分的段）。用 6e1 的 `sunaba`：做的時候上一層的 `.cargo/config.toml` 的 `[patch.crates-io]` 指到旁邊的 checkout，發版之後拿掉，換成 crates.io 的 0.1.3。`cargo update -p sunaba` 會連帶把幾個用版本範圍依賴 `windows-sys` 的 crate（`errno`、`rustix`、`socket2`、`tempfile` 這些）換到舊的 `windows-sys`，所以 `Cargo.lock` 只改 `sunaba` 的版本和 checksum，用 `cargo metadata --locked`、`cargo fetch --locked`（checksum 和下載的 crate 一樣）確認，`gpu_sandbox_linux::`、`renderer_sandbox::` 用它重跑都過。

**`viz`**：`run_gpu_process` 多一個參數 `GpuSandbox`：`BeforeViz`（macOS 一開始就進的，和 `--no-sandbox`）或 `OnceDeviceMade(enter)`（Linux）。`serve_gpu_channel` 回 `RendererChannels`：IO thread 收到的 renderer 的通道先放著（`HeldChannels`，一把鎖，每收到一條和打開時各拿一次），`open` 之後才服務，之後來的直接服務。`once_device_made` 是 `CrGpuMain` 建好 renderer（offscreen 的或視窗的，同一個 closure）之後、Viz 畫之前做的：先進 sandbox、再打開通道，回「device 遺失時能不能在這裡再建」；不能時 `WgpuRenderer::make_no_device_again`，之後 device 遺失時 `recreate_context` 直接失敗、Viz 說畫不了。

**`shell`**：`gpu_sandbox::enter` 在 Linux 上回 `OnceDeviceMade(linux::enter_or_end)`（進不了時在 stderr 說明、當場以 5 結束）；`gpu_sandbox::linux::policy`（`Policy::multi_threaded`）；環境的清單在 Linux 上打開（`LIMITS_ENVIRONMENT`；開頭的 `GPU_PREFIXES`、名字的 `GPU_VARIABLES`）；probe 在 Linux 上先起 `sunaba-earlier` 的 thread 再進。

**做的時候定的細節**：

- 帶路徑的 system call 全部回 `EACCES`、不結束 process，x86-64 舊的那些（`open`、`stat`、`mkdir`……）和 `fchmod`、`fchown` 也是；`newfstatat`、`statx` 問一個 fd（空的路徑）時也回 `EACCES`，標準函式庫再用 `fstat`（放行）。
- Mesa 的 worker thread（`util_queue`）開始時改自己的排程：`sched_setscheduler`（`SCHED_BATCH`）、`setpriority`（19）、`sched_setaffinity`（全部的 CPU）。一開始沒列，GPU process 進去之後就被 `SIGSYS` 結束，一個一個補上才看到下一個。三個都回 `EPERM`：它們都能指定任何 thread 的 id（別的 process 的也是），Mesa 失敗了照常跑（一般的優先順序、開始時的 CPU）；Chromium 照參數放行（`bpf_gpu_policy_linux.cc`，2026-12-21 讀的：`sched_setaffinity` 只給自己的 process，自己的 thread 的 id 由 SIGSYS 的 handler 改寫成 0；`sched_setscheduler` 給任何 thread、不是即時的優先順序，註解說 Mesa 的 `util_queue` 要）。看 thread 的 id 是不是自己的 process 的 seccomp 做不到，要 handler 改寫，Mesa 又不管成不成功，不值得。
- `fallocate` 只放行 `FALLOC_FL_KEEP_SIZE | FALLOC_FL_PUNCH_HOLE`：lavapipe 放掉記憶體時在它自己的 memfd 上挖洞（用 lavapipe 跑情境時 GPU process 因 `SIGSYS` 結束，量到的）。
- 進了 sandbox 的 device 遺失時不在原地重建，見已決定的事項第 73 條改寫的那段：RADV 在 sandbox 裡建 device 失敗的路上自己當掉。
- `ioctl` 照種類放行用 `MaskedEquals`（第 8 到 15 位）；Rust 沒有用到 `FIOCLEX`、`FIONBIO`（第 75 條），不放行。

**量到的**（數字也寫在已決定的事項第 73、74、75、77 條改寫的那幾段）：進的時候 GPU process 有 Viz 的 thread、Mesa 的 9 條，和 wgpu 的 GL 後端列 adapter 時 EGL 起的 `cs0`、`gdrv0`、`gl0`；進了約 1 ms 之後 Mesa 起 `disk$` thread（在 sandbox 裡）。之後被拒的只有 Mesa 的快取（建目錄約 100 次、開檔十來次，都在第一秒）和那三個改排程的；沒有 `socket`、`connect`。啟動到第一張截圖（debug build，`--gpu-process --headless`，各 10 次的中位數）：RADV 上 sandbox 裡 97 ms、外面 96 ms、外面關掉 Mesa 的快取 97 ms；lavapipe 上 126、109、142 ms。

**新的測試**：`viz` 的 `viz_main::a_renderers_channel_is_read_only_once_the_channels_are_opened`、`viz_main::a_renderers_channel_is_read_once_the_gpu_process_is_in_its_sandbox`、`wgpu_renderer::drawing_tests::a_lost_device_isnt_made_again_where_none_is_to_be`；`shell` 的 `gpu_sandbox::tests::the_gpu_process_is_given_a_renderers_variables_and_the_graphics_stacks`（Linux 的那一份）；`shell` 的 `tests/it/gpu_sandbox_linux.rs` 的 9 個：`every_thread_of_a_gpu_process_that_draws_is_in_the_sandbox`、`a_gpu_process_that_loses_its_device_in_the_sandbox_is_started_again`、`a_gpu_process_has_only_the_listed_part_of_its_browsers_environment`、`the_probe_enters_with_a_thread_running`、`a_gpu_process_opens_no_file_and_looks_at_no_path`、`a_gpu_process_that_reaches_outside_its_process_is_ended`、`a_gpu_processs_ioctls_are_the_gpus_kinds`、`a_gpu_process_changes_no_threads_scheduling`、`a_gpu_processs_calls_are_allowed_for_the_arguments_it_uses`（probe 的在呼叫的 thread、進之前起的 thread、之後起的 thread 上各試一次）。`renderer_sandbox` 的三個輔助函式改成 `pub(crate)` 給它用。

**Mutation test**（`mutants-stage6e2.toml`，`test.py mutate --keep-going`，在 16 GiB 的 cgroup 裡）：27 個都抓到。第一次跑時一個 mutant 的 `from` 因為 `cargo fmt` 換了行對不上、一個的測試指令的模組名寫錯（篩不到測試，第一次報沒抓到），改好之後整份重跑。

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| 先打開 renderer 的通道再進 sandbox；拿到就打開；不進 sandbox | `viz_main::a_renderers_channel_is_read_once_the_gpu_process_is_in_its_sandbox` |
| 進了 sandbox 的照樣原地重建 device（`once_device_made` 回 true） | 同上 |
| 不告訴 renderer 不要再建 device | `gpu_sandbox_linux::a_gpu_process_that_loses_its_device_in_the_sandbox_is_started_again`（log 沒有「none is made again」、舊的 GPU process 是自己當掉的） |
| `make_no_device_again` 之後照樣重建 | `wgpu_renderer::drawing_tests::a_lost_device_isnt_made_again_where_none_is_to_be` |
| Linux 上不進 sandbox；policy 只套在呼叫的 thread（拿掉 `multi_threaded`）；probe 不先起 thread | `gpu_sandbox_linux::`（`Seccomp` 是 0、先起的 thread 開得了檔案、`earlier` 試不了） |
| 環境：Linux 上給整份、給 compositor 在哪裡（`WAYLAND_`、`XDG_RUNTIME`）、不給 `MESA_`、不給 `HOME` | `gpu_sandbox_linux::a_gpu_process_has_only_the_listed_part_of_its_browsers_environment` |
| 帶路徑的 system call 放行、結束 process；x86-64 舊的結束 process | `gpu_sandbox_linux::a_gpu_process_opens_no_file_and_looks_at_no_path` |
| 改排程的三個放行、結束 process | `gpu_sandbox_linux::a_gpu_process_changes_no_threads_scheduling` |
| `ioctl` 不看種類、種類讀錯一個 byte、不放行 `'F'`、不放行 `TCGETS2` | `gpu_sandbox_linux::a_gpu_processs_ioctls_are_the_gpus_kinds` |
| `fallocate` 任何 mode 都放行、不放行；`kill` 給任何 process；`PR_SET_DUMPABLE` 1；`prlimit64` 設上限 | `gpu_sandbox_linux::a_gpu_processs_calls_are_allowed_for_the_arguments_it_uses`、`a_gpu_process_that_reaches_outside_its_process_is_ended` |

沒有測試、只靠審查的（寫進 `docs/test-gaps.md`）：進不了 sandbox 時以 5 結束；`run_gpu_process` 在 Viz 畫之前呼叫 `once_device_made` 的那一步；別家驅動（Intel、NVIDIA、Arm）要的。

**檢查**：`python3 scripts/test.py scenarios --window --gpu-process`（真的視窗，GPU process 在 sandbox 裡）123 個都過，log 裡沒有 `sunaba:` 那一行，GPU process 的結束都是 0，除了 `gpu-crash`（abort）和 `gpu-lost`（Browser kill 的那一個）。`python3 scripts/test.py scenarios --gpu-process` 在 RADV 和 lavapipe（`MACHOPO_GPU_ADAPTER=cpu`）上各 162 個都過。`cargo test -p shell --test it gpu_sandbox_linux::` 在 RADV 和 lavapipe 上都過。

- `cargo test -p viz -p shell -p browser` 都過；`sanity.py` 的 deps、spans、boundary、tla、unsafe、tests、numerics、docs 都過；`cargo clippy -p viz -p shell -p browser --all-targets -- -D warnings`、`cargo fmt --check`；`viz` 用 macOS（`aarch64-apple-darwin`）和 Windows（`x86_64-pc-windows-msvc`）的 target 跑 `cargo clippy --all-targets -- -D warnings`。`shell` 在這台編不了那兩個 target（`net` 用的 `aws-lc-sys` 要那個平台的 C 編譯器），它在 macOS 上的那一段（`gpu_sandbox::enter` 和 macOS 的測試）沒在 macOS 上編過。
- clippy 要 `IOCTL_TYPES` 寫成 `*b"dbuF"`，改了之後那個 mutant（不放行 `'F'`）的 `from` 跟著改，單獨再跑一次也抓到。
- `python3 scripts/test.py browser fuzz --side-by-side`（GPU process 的 IO thread 收 renderer 的通道改了）：四個各 5 分鐘都沒有失敗（`renderer_to_gpu` 約 21 萬次、`gpu_message` 約 26 萬次、`renderer_message` 約 17 萬次、`compromised_renderer` 約 5 萬次）。

### 第 6f 段（2026-12-21 到 22，同一台：Fedora 45、kernel 7.3.9、AMD Radeon 890M（RADV，Mesa 26.3.2）、GNOME 的 Wayland（mutter 51.2）、2256×1504、scale 約 1.33、60 Hz）

開始時定的：已決定的事項第 79 到 81 條。

**`shell`**：`GPU_PROCESS_BY_DEFAULT` 在 Linux 上也是 true。`main` 決定 Viz 在哪裡時問平台的視窗少了什麼（`WindowLacks`）：什麼都顯示不了（`Everything`），或只是顯示不了另一個 process 畫的（`GpuProcess`）。Linux 照 `viz_platform::linux::wayland_window_supported` 分：沒有 Wayland 的 compositor 或少了子 surface 的三個 global 是前者，kernel 太舊或 dmabuf 不到第 4 版是後者；macOS 少了私有的 API 是後者。前者哪一種模式都以 2 結束。後者時 macOS 的預設退回 thread、記一行 warning（`FALLS_BACK_WHERE_WINDOW_LACKS` 只有 macOS），Linux 的預設和 `--gpu-process` 以 2 結束、提 `--in-process-gpu`。`window.rs` 的 Linux 的視窗：thread 模式也畫在子 surface 上，拿掉自己的 surface 和 60 Hz 的 timer（`ShellEvent::MakeSurface`、`surface_presenter` 只剩 macOS 和 Windows 用）；`Running` 的 `WaylandWindowExtent` 不再是 `Option`；預設的 GPU process 給 `window_fall_back`，建新的子 surface、wgpu 的 surface 和 VSync，拿 `Running` 的同一個 extent。GPU process 畫的視窗 Browser 不建 wgpu 的 instance（已決定的事項第 82 條，量到之後定的）：`window_instance` 只在 thread 模式的視窗和 `window_fall_back` 裡呼叫，用同一個 display。

**`viz_platform`**：`dmabuf_presentation_supported` 換成 `wayland_window_supported`（少了什麼回 `WaylandLack::Subsurface` 或 `Dmabuf`，先查子 surface 要的，再查 kernel 和 dmabuf）；`create_wayland_window` 收呼叫的一方建好、留著的 `WaylandWindowExtent`，`WaylandWindow` 不再帶它；`WaylandWindowExtent::new` 公開。

**工具**：`test.py` 在 Linux 的 `--window` 沒給選項時也設 `MACHOPO_GPU_PROCESS=1`；cargo test 的真視窗在 Linux 上也加 `--gpu-process`；`bench.py raster --window` 在 macOS 和 Linux 上給 `--gpu-process`（`viz_in_gpu_process`）。最後這個是量的時候才發現的：原本寫著只有 macOS，第一次量的 `--name process` 其實是 thread（報告寫著 Viz 在 Browser 的 process），修了之後重量。

**做的時候定的細節**：

- 連不上 Wayland 的 compositor（X11 的 session、`WAYLAND_DISPLAY` 指到不存在的）算少了子 surface 的：thread 的也不開，訊息說 X11 的視窗不行。
- 兩樣都少時先說子 surface 的：這時提 `--in-process-gpu` 沒有用。
- 只少了 GPU process 要的時，訊息照開關分：`--gpu-process` 的以「--gpu-process:」開頭；預設的說 `--in-process-gpu` 沒有 GPU process 的 sandbox。
- `gpu-fallback` 情境多一步：退回之後改大小（`resize 600 600`），頁面照新的大小排版（`expect-differs`）。

**新的測試**：`shell` 的 `tests/it/window_linux.rs` 的 `no_window_opens_without_a_wayland_compositor`（預設的、`--gpu-process`、`--in-process-gpu` 都以 2 結束、說沒有 compositor、不提 `--in-process-gpu`）；`shell` 的 `where_viz_runs` 改寫成三種平台的組合（沒有預設的、有預設不退的、有預設會退的）各試一次，加上兩個常數和 `wayland_lacks` 的對應；`viz_platform` 的 `dmabuf_host::tests::a_window_needs_the_subsurfaces_globals_and_a_gpu_process_dmabufs_too`；`automation_pipe::told_nothing_viz_runs_where_the_platform_has_it` 改成 Linux 也有 GPU process；`scripts/viz_mode_test.py` 的 `test_a_real_windows_is_macoss_and_linuxs`；`raster_test.py` 的 `test_viz_is_a_gpu_process_unless_asked_or_windowss_window`；`automation_pipe::the_real_window_is_driven_the_same`（`MACHOPO_WINDOW_TESTS`）在 Linux 的 GPU process 模式下讀 Browser 的 `/proc/<pid>/maps`，沒有 `libvulkan`、`libEGL`、`libgallium`。

**Mutation test**（`mutants-stage6f.toml`，`test.py mutate --keep-going`，在 16 GiB 的 cgroup 裡）：22 個，19 個抓到。第一次跑時一個 mutant 的 `from` 因為 `cargo fmt` 換了行對不上，改好之後整份重跑；之後 `window.rs` 改了，那 4 個的 `from` 跟著改、再跑一次，結果一樣。

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| Linux 的預設是 thread；`main` 把 Linux 的視窗少的都當成只少了 GPU process 的 | `where_viz_runs`、`window_linux::` |
| 什麼都顯示不了的視窗用 thread 開；headless 也問視窗少了什麼；會退的平台不退、不退的退；少了子 surface 時 thread 照開 | `where_viz_runs`（執行檔的那一個是 `window_linux::`） |
| 沒有 compositor 算少了 dmabuf | `window_linux::` |
| 不查 `wp_single_pixel_buffer_manager_v1`；任何 kernel 都有 sync_file；舊的 kernel 算少了子 surface；dmabuf 第 3 版就行；先查 GPU process 要的 | `dmabuf_host::tests::a_window_needs_the_subsurfaces_globals_and_a_gpu_process_dmabufs_too` |
| 預設的 GPU process 的視窗不退 | `python3 scripts/test.py scenarios --window gpu-fallback` |
| `test.py` 的 Linux 的真視窗照預設 | `scripts/viz_mode_test.py` |
| raster 工具在 Linux 的真視窗上用 thread、不聽 `--in-process-gpu` | `raster_test.py` |
| GPU process 畫的視窗 Browser 照樣建 wgpu 的 instance | `automation_pipe::the_real_window_is_driven_the_same`（`MACHOPO_WINDOW_TESTS=1`） |

沒抓到的 3 個（寫進 `docs/test-gaps.md` 的「能補、還沒補的測試空缺」裡 Linux 的視窗退回 Browser 的 process 的那一列，只靠審查和手動）：

| 弄壞的地方 | 為什麼沒抓到 |
| --- | --- |
| `--gpu-process` 的視窗也退回 thread | 情境裡沒有當掉三次的 `--gpu-process` 的視窗（`gpu-crash`、`gpu-lost` 只當一次） |
| 退回時的 presenter 拿另一個 extent；一開始就是 thread 的 presenter 拿另一個 extent | 截圖是 Viz 讀回來的，看不到 compositor 照子 surface 的 viewport 裁掉的 |

**量到的**（第 81 條；表和說明記在 Speedometer 量測工具那份 RFC 的 `progress.md`，`rfcs/0012-speedometer/progress.md` 的「量測的紀錄」，2026-12-22 的那一筆）：

- `bench.py ipc` 的兩個 canvas 的 case：兩種一樣（`canvases-shown-small` 38.3 對 38.2 ms、CPU 47.9 對 48.0 ms；`canvas-one-to-one` 16.7 ms、CPU 7.87 對 7.83 ms）。
- `bench.py raster --window`：捲動時兩種差不多，Viz 畫一個 frame 沒有 macOS 那樣多 1 ms 以上；改大小時 GPU process 在同樣的時間裡更新的次數多（gutenberg 71 對 58），每個 tile 送到 GPU 多約 15%，Viz 畫一個 frame 反而快；frame 的訊息從 Browser 的 IO thread 搬到 GPU process 的。
- 啟動到 Viz 畫出第一個 frame（`perf`，輪流各 10 次的中位數）：headless 的 GPU process 66 ms、thread 57 ms；Wayland 的視窗原本 GPU process 160 ms、thread 131 ms，多的 29 ms 是 Browser 建 wgpu 的 instance（載入 13 個 Vulkan 的 ICD 和 EGL，用不到）。照第 82 條改了之後 GPU process 的視窗 121 ms，Browser 的 RSS 從約 201 MB 變約 131 MB。

**檢查**（整個第 6 階段做完的那一次）：

- `cargo test --workspace`：第一次 `automation_pipe::told_nothing_viz_runs_where_the_platform_has_it` 失敗（寫死了只有 macOS 預設有 GPU process），改了之後用 `--no-fail-fast` 重跑，只有 `html` 的 `xml::billion_laughs_and_circular_entities_fail_fast` 失敗：它要 2 秒內做完，那一次 2.95 秒；單獨跑三次各 1.7 秒都過。debug build 本來就只差 0.3 秒，整個 workspace 同時跑時機器忙就超過，和這一段無關，沒有改。第 82 條改了 `window.rs` 之後 `cargo test -p shell -p viz_platform` 再跑一次都過（`shell` 136 + 18 + 1,155 個，`viz_platform` 54 個）。
- `cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`（第 82 條之後再跑一次）；`shell` 在這台編不了 macOS 和 Windows 的 target（`aws-lc-sys`），`window.rs` 裡 Linux 以外的 `cfg`（`SurfacePresenter` 的 import、`window_instance` 在 macOS 和 Windows 上照舊一開始就建）用讀的。
- `sanity.py` 的 deps、spans、boundary、tla、unsafe、tests、numerics、docs；`scripts/viz_mode_test.py`；`scripts/bench/raster/raster_test.py`（14 個）。
- 真視窗的情境：`python3 scripts/test.py scenarios --window`（現在沒給選項就是 GPU process）和 `--in-process-gpu`，第 82 條之前、之後各跑一次，每次 123 個都過，`pipe --window`（`the_real_window_is_driven_the_same`，GPU process 時看 Browser 沒有驅動）、`platform --window`（`MACHOPO_WINDOW_TESTS=1` 的 `viz_platform` 的 `linux::`）也過。真視窗的 `gpu-fallback` 的 log：當掉三次之後「Viz runs in the browser's process」，退回之後的截圖對，改大小之後照新的大小排版。
- 沒有平台視窗的情境（`python3 scripts/test.py scenarios gpu-fallback`）也過；沒改到 Browser 收訊息的程式，沒跑 `browser fuzz`。
- 手動（2026-12-22）：`machopo`（預設的 GPU process，`perf`）開一頁左上藍、右下綠、中間紅色方塊在動的頁面，用 automation pipe 從網址列打三次 `about:gpucrash`，之前、之後、改成 700×500 和 1200×900 之後各用 screenshot portal 截兩張整個螢幕，只找那三個顏色的位置和看視窗那一塊（沒有放進 repo，用完就刪）：退回之後工具列和頁面都在、紅色方塊在動；綠色方塊在新的右下角，藍到綠的寬是 933 和 1,600 px（700 和 1,200 乘 1.33），高照視窗減掉工具列，沒有被裁在原本的大小。log：三次都換了新的 GPU process（第三次之後「Viz runs in the browser's process」），退回之後 `configured Wayland subsurface presenter`。人開視窗確認（2026-12-22，使用者）：同樣用 automation pipe 打三次 `about:gpucrash` 退回之後的 `about:demo`，拖拉視窗邊緣改大小沒有問題。

### 第 7a 段（2026-12-22，Windows 11 Home build 26300、AMD Radeon RX 7900 XTX（driver 32.0.32031.5009）、i9-13900K、32 個邏輯 CPU、3840×2160 144 Hz）

開始時定的：已決定的事項第 83 到 85 條；做的時候看到、定的：第 86、87 條。

**只在 Windows 上壞的**：

- `browser` 的整合測試的執行檔也是一些測試起的 renderer process 和 GPU process，連進了 wgpu（`user32`、`gdi32`、`opengl32`），作業系統在 process 啟動時就載入它們；在 renderer 的 sandbox（關掉 win32k 的呼叫）裡起不來，以 `0xC0000142`（DLL 初始化失敗）結束：`renderer_process::a_renderer_process_that_ran_out_of_its_memory_is_told_apart` 每次失敗。`crates/browser/build.rs` 讓整合測試照 `machopo` 執行檔的清單 `/DELAYLOAD` 這些 DLL（第一次呼叫時才載入）。
- `renderer_process` 的三個測試原本只在 Unix 上跑（`a_renderer_is_given_a_channel_to_a_gpu_process_started_again_with_its_grants`、`once_no_gpu_process_runs_renderers_send_by_the_browser`、`a_renderer_with_no_channel_to_the_gpu_process_doesnt_start`），在 Windows 上也過，拿掉 `#[cfg(unix)]`；最後一個的「process 不在了」（`state_of` 用 `ps`）照舊只在 Unix 上看。
- clippy 的 `-D warnings` 在 Windows 上擋下兩個：`shell` 的 `WindowLacks::Everything` 沒人建（Windows 的視窗什麼都顯示得了，`cfg_attr(windows, expect(dead_code))`）；`gpu_sandbox.rs` 的測試的 `OsStr` 只有 macOS 和 Linux 用。
- `test.py` 的說明、`docs/testing.md` 和 `docs/limitations.md` 還寫著 Linux 的視窗預設是 thread（6f 之後不是），改掉。

**watchdog 的不算睡眠的時鐘**（第 84 條）：`ipc::LiveTicks`，Windows 上讀 `QueryUnbiasedInterruptTimePrecise`（100 ns 一個單位），macOS 和 Linux 上是 `Instant`；`gpu_watchdog` 比它和算睡眠的時鐘走了多久。新的測試：`ipc` 的 `time_ticks::the_live_clock_goes_forward_as_time_does_while_the_machine_is_awake`；`gpu_watchdog` 的 `the_two_clocks_keep_instants_time_while_the_machine_is_awake`（原本的 `the_clock_that_counts_sleep_keeps_instants_time_while_the_machine_is_awake`，改用 `LiveTicks`）。做的期間這台沒睡過，真的睡過之後等兩倍沒有確認（測試不能讓機器睡，`docs/test-gaps.md` 的 watchdog 那一列）。

**GPU process 結束時不等 Viz**（第 86 條，量到的和做法在那一條）：新的測試 `viz` 的 `viz_main::tests::the_first_message_comes_once_and_then_the_browsers_going`、`the_gpu_process_waits_for_viz_till_its_browser_goes`；`shell` 的 `automation_pipe::a_gpu_process_ends_as_machopo_does_whatever_viz_is_doing`（`about:gpuhang` 讓 Viz 卡住、watchdog 的期限 300 秒，machopo 照樣結束：沒有放棄等的那一行，GPU process 自己以 0 結束）。改了之後整套 `shell` 的整合測試跑三次，「gave up on the GPU process」從每次 5、6 行變成沒有。

**新分頁的 sink 先登記**（第 87 條，重現和原因在那一條）：拿掉 `WebContents::register_frame_sink`，`shell` 的視窗、headless 的迴圈和 21 個測試不再自己登記。新的測試 `browser` 的 `renderer_process::a_new_tabs_sink_is_registered_before_its_process_is_granted_it`（真的 renderer process，新分頁和它開的視窗：同一個佇列裡登記在 `SinkGrant::Own` 之前）；`web_contents` 的 `register_frame_sink_id_enqueued_before_create_local_root` 多看新分頁的；`navigation::a_renderer_launched_again_has_a_frame_sink_of_its_own` 跳過分頁建立時的那一次登記。

**Mutation test**（`mutants-stage7a.toml`，`test.py mutate --keep-going`）：14 個，11 個抓到。

| 弄壞的地方 | 抓到的測試 |
| --- | --- |
| `LiveTicks` 的讀數只留整秒；一個單位當成 1 µs；兩次讀數相減反過來 | `ipc` 的 `time_ticks::` |
| 整合測試的執行檔啟動時就載入全部 DLL | `renderer_process::a_renderer_process_that_ran_out_of_its_memory_is_told_apart` |
| GPU process 等 Viz 等多久都等；第一則訊息的那一端收到時就放掉；第二則 `INIT` 照收 | `viz_main::tests::` |
| 新分頁的、新視窗的 sink 在給 renderer 之後才登記 | `renderer_process::a_new_tabs_sink_is_registered_before_its_process_is_granted_it` |

沒抓到的 3 個：

| 弄壞的地方 | 為什麼沒抓到 |
| --- | --- |
| Windows 上 `LiveTicks` 讀算睡眠的 `QueryInterruptTimePrecise`；watchdog 不算睡眠的那一邊讀成算睡眠的時鐘 | 醒著時兩個時鐘走得一樣，測試不能讓機器睡（`docs/test-gaps.md`） |
| 通道結束時不放掉第一則訊息的那一端 | 等價：IO 的迴圈告訴 handler 通道結束之後就放掉 handler，那一端跟著放掉 |

**看到、和這一段無關的**：

- `shell` 的 `automation_pipe::discovery_tells_of_the_tabs`、`the_machopo_domain_uses_the_window` 在整套 `shell` 的整合測試裡幾乎每次失敗，單獨跑都過，thread 模式（`--in-process-gpu`）和改這一段之前一樣；RFC 0212、0213 的 `progress.md` 也記過前者在整套同時跑時失敗。前者：`about:crash` 的 renderer 的 `targetCrashed` 說 `killed`、不是 `crashed`，結束碼是 1（`TerminateProcess` 的）。Browser 看到 renderer 的通道結束之後等 200 ms（`render_process_host` 的 `GONE_EXIT_WAIT`），還沒結束就 kill【推論：Windows 上當掉的 process 通道先斷，WER 和拆位址空間做完才算結束，機器忙時超過 200 ms；沒有量那一段多久】。後者：Ctrl+Home（捷徑，到不了頁面）前後的兩張截圖不一樣，原因沒有找到。都沒有改，之後再查。
- process 邊界的壓力測試自己的測試（`scripts/boundary/boundary_test.py`，40 個）在 Windows 上 `Processes.test_memory_now_is_not_the_peak` 每次失敗：Windows 上量的是 `PagefileUsage`（private 的 commit），Python 的匿名 `mmap` 是 pagefile 撐的 section，不算在裡面，寫滿 64 MiB 也沒長。2026-12-14 為了 macOS 改成 `mmap` 時開始的，和這一段無關，沒有改。
- 整套 `shell` 的整合測試每次有 2 行 renderer 的「shutdown gave up」（machopo 結束時 renderer 2 秒內沒結束、被 kill），thread 模式和改之前也有，沒有查是哪兩個測試。

**檢查**：

- `cargo test -p browser -p shell` 跑三次：`browser` 366 + 471 個、`shell` 135 + 19 + 1,128 個，除了上面兩個都過；`hot_paths::ten_frames` 單獨連跑 12 次都過（第 87 條之前 6 次壞 2 次）。`cargo test -p viz`（222 個）和 `-p ipc` 在改 GPU process 的結束時跑過。
- `cargo clippy --workspace --all-targets -- -D warnings`（第 87 條之前；之後 `-p browser -p shell`）、`cargo fmt --check`。
- `sanity.py` 的 deps、spans、boundary、tla、unsafe、tests、numerics、docs。
- 兩種模式（`--gpu-process`、`--in-process-gpu`）各跑一次，第 87 條改完之後：
  - 情境（`test.py scenarios`）：162 個都過。
  - reftest（`test.py reftest`）：168 個都照預期。
  - WPT 的 `css/css-transforms`、`uievents`、`pointerevents`、`html/semantics/embedded-content/the-iframe-element`：1,047 個測試、7,389 項。`css/css-transforms` 一次給整個目錄就 `WinError 206`（清單裡有 493 個路徑），分三批給（`docs/limitations.md` 的「平台和建置」補上）。`the-iframe-element` 兩種模式都是 17 項非預期，逐條一樣，是第 2b 段起記的那一批（sandbox 的彈出視窗和下載的非預期通過、`iframe_sandbox_navigation_download_allow_downloads.sub.tentative` 的 `<object>` 逾時）。GPU process 那一輪另有 1 個：reftest `css/css-transforms/3dtransform-and-position-sticky-002.html` 差 128 個 pixel、每個 channel 最多差 1；單獨跑兩種模式各 4 次都過。原因是下一條的 WARP：那一批裡有 44 個 machopo 在 WARP 上畫【推論：參考圖和測試是不同 adapter 的 machopo 畫的；wptrunner 的 executor 留著參考圖的截圖，瀏覽器重開之後可能換了 adapter】。
- Windows 上同時開著的 machopo 超過 10 個，之後開的在 WARP 上畫。WPT、reftest 和 `shell` 的整合測試每次都有約 20 個「viz: no GPU」，兩種模式都有，和這一段無關。原因查到了：這張 AMD 的 D3D12 驅動讓同一個執行檔名稱的 process 最多 10 個有 device。量的：
  - machopo（`scripts/bench/common.py`，問它用哪個 adapter）：一個接一個開、都開著，兩種模式都是前 10 個 GPU、之後 WARP；同時開 1、4、8、12、16、24、32 個時，WARP 的是 0、0、0、2、4、11、17 個。
  - 只呼叫 `D3D12CreateDevice` 的 process（Python 的 ctypes，不經過 wgpu）：前 10 個成功，第 11 個起 `0x887A0005`（`DXGI_ERROR_DEVICE_REMOVED`）。驅動在每個成功的 process 建的 event（`AMDSetHookE_<pid>`），失敗的沒有。
  - 誰和誰算在一起：python 開滿 10 個時 `pythonw` 和 machopo 都還拿得到；machopo 開滿 10 個時，別的資料夾的 `machopo.exe` 拿不到，改了檔名的複本和硬連結拿得到。
  - 沒有上限的：同一張 GPU 的 D3D11（14 個）、Vulkan（20 個），WARP 的 D3D12（14 個）。
  - 對這份 RFC：一個 machopo 不管 Viz 在哪裡都只有一個 process 有 device，7b 要比的兩條路也是，所以不改設計；第 7e 段量測時同時只開一個。`docs/limitations.md` 的「Viz、GPU 和記憶體」原本把它記成機器忙的時候列舉不到，改成這個原因。
- process 邊界的壓力測試（`test.py boundary`，`ci`，GPU process）：84 個，1 個非預期：`render-passes` 非預期的通過。它的 Windows 的預期（Browser 的記憶體超過）是 Viz 在 Browser 的 thread 時記的，第 2c 段在 macOS 上就看過 GPU process 時通過；拿掉 Windows 的預期、改註解，單獨再跑一次照預期。`--explore 20`：20 個 seed 都過。
- `test.py browser fuzz --side-by-side --jobs 2 --minutes 10`（cargo-fuzz 0.13.2，ASan）：四個都沒有 crash、逾時或記憶體超過；`renderer_message` 37 萬次、`compromised_renderer` 9 萬次、`gpu_message` 72 萬次、`renderer_to_gpu` 25 萬次。第一次在 Windows 上跑：直接跑會連結失敗，用環境變數換成 MSVC 的 `link.exe`（`docs/limitations.md` 的「平台和建置」）。

### 第 7b 段（2026-12-22，Windows 11 Home build 26300、AMD Radeon RX 7900 XTX（driver 32.0.32031.5009）、i9-13900K、3840×2160 144 Hz、scale 1.5）

開始時定的：已決定的事項第 88 條；兩個原型做完之後定的：第 89 條（走 B）。原型在 `prototype/windows.patch`，沒有合併，`crates/` 和 7a 之後一樣。`target/debug`（`dev` profile）、`anim.html`，幾種模式輪流開。

#### 先做的 B

thread（`--in-process-gpu`）、GPU process 用 Browser 轉送的 VSync、GPU process 自己建 VSync。

**跑動畫時的 CPU 和延遲**（視窗 1600×1000，各 3 次、每次 12 秒；換顏色各 180 次）：

| | thread | GPU process，轉送 | GPU process，自己建 |
| --- | --- | --- | --- |
| CPU（一個核心的 %）：Browser、GPU process、renderer | 35.1、沒有、12.3（共 47.5） | 2.7、34.9、13.3（共 50.9） | 2.0、35.8、14.3（共 52.2） |
| present 的間隔 p50（每 240 個） | 6.93 到 6.98 ms | 6.95 到 7.00 ms | 6.95 到 7.02 ms |
| present 到 DWM 顯示它，p50 | 12.3 到 12.5 ms | 12.2 到 12.7 ms | 12.2 到 12.4 ms |
| 叫網頁換顏色到螢幕上變色，動畫在跑：p50、p90 | 26.8、31.7 ms | 25.3、28.3 ms | 25.2、28.5 ms |
| 同上，網頁靜止：p50、p90 | 21.0、27.6 ms | 22.6、30.3 ms | 21.1、28.3 ms |
| VSync 的 tick 到 Viz，p50 | 22 到 29 µs | 29 到 58 µs | 23 到 31 µs |

CPU 的總和 GPU process 多 3 到 5 個百分點，和每次之間的差（Browser 或 GPU process 一項就差 2 到 8 個百分點）差不多大。

**改大小**（800×600 到 1400×1000 來回，每次 243 個大小、間隔 16 ms，各 3 次）：

| | thread | GPU process，轉送 | GPU process，自己建 |
| --- | --- | --- | --- |
| 100 ms 內沒有畫出那個大小的 | 6、3、4 | 4、4、6 | 5、5、7 |
| 視窗變成那個大小到 present 它：p50、p90、p99 | 14.2、23.0、34.5 ms | 15.2、23.5、35.1 ms | 14.8、23.8、36.2 ms |
| 螢幕上內容的右緣落後視窗：p50、p90、最大（另外各 3 次） | 0、22、68 px | 0、22、68 px | 0、22、68 px |

**GPU process 結束、device 遺失**（結束 GPU process 用 `TerminateProcess`，各兩次）：

| | 螢幕上 |
| --- | --- |
| 重開，沿用原本的 handle | 新的 GPU process 建 swap chain 失敗（`0x887A0036`），machopo 結束 |
| 重開，新的 handle，畫好第一個 frame 才換 | 舊畫面留 547 到 576 ms，接著動；4 次有 2 次看到網頁白約 10 ms |
| 重開，新的 handle，立刻換 | 黑 409、422 ms |
| 同上「畫好才換」，WARP | 舊畫面留約 470 ms，之後約 0.5 秒網頁沒有內容 |
| `about:gpulost`，GPU process | 舊畫面留約 150 ms，接著動（WARP 約 0.8 秒） |
| `about:gpulost`，thread | 黑約 91 到 105 ms，約 150 到 190 ms 後接著動 |

**WARP**（`MACHOPO_GPU_ADAPTER=cpu`，同樣的視窗，各 2 次）：三種模式都用掉約 10 到 12 個核心；叫網頁換顏色到螢幕上變色，靜止時 p50 是 276、275、227 ms，動畫在跑時每種都有超過 1 秒的（量到 1 秒為止）。

#### A 和 B

同一個執行檔（加了 manifest），VSync 都由 Browser 轉送，和 thread 模式一起重量一次。

| | thread | B | A |
| --- | --- | --- | --- |
| CPU（一個核心的 %）：Browser、GPU process、renderer | 38.5、沒有、13.2（共 51.7） | 3.9、33.8、11.8（共 49.6） | 2.9、33.3、12.0（共 48.2） |
| present 到 DWM 顯示它，p50 | 12.2 到 12.4 ms | 12.2 到 12.4 ms | 12.3 到 12.5 ms |
| 叫網頁換顏色到螢幕上變色，動畫在跑：p50、p90 | 26.9、32.3 ms | 23.3、28.9 ms | 25.3、28.6 ms |
| 同上，網頁靜止：p50、p90 | 21.8、29.1 ms | 22.4、30.6 ms | 20.6、28.2 ms |
| 改大小：100 ms 內沒有畫出那個大小的（每次 243 個） | 3、6、6 | 6、5、3 | 4、4、6 |
| 改大小：視窗變成那個大小到 present 它，p50、p90 | 13.9、22.3 ms | 14.6、22.2 ms | 14.9、23.5 ms |
| 放大時右緣是頁面、底色、什麼都沒有（黑） | 62.7%、37.0%、0.3% | 66.0%、33.8%、0.3% | 66.9%、33.0%、0.1% |
| 結束 GPU process（各 2 次） | — | 舊畫面留 549、562 ms | 黑 576、559 ms |
| `about:gpulost`（各 2 次） | 黑約 93 ms | 舊畫面留約 143 到 178 ms | 黑約 91、113 ms |
| GPU process 暫停時，Browser 的視窗改大小 p50、最大 | — | 0.49、3.4 ms（平常 0.44、1.8） | 0.46、4.0 ms（平常 0.44、0.8） |
| GPU process 暫停時關 machopo | — | 2.12 秒 | 2.13 秒 |
| 第二層和標記差幾個 frame，機器閒著（各 3 次、每次 10 秒） | 1：99.9% | 1：99.9% | 1：99.9% |
| 同上，另有 40 個 process 佔滿 CPU | 1：66%、0：34% | 1：42%、0：57% | 1：41%、0：59% |

A 的子視窗一直比螢幕大時（不跟著改大小）數字一樣。WARP（各 1 次）：靜止時換顏色 p50 是 253、217、243 ms；結束 GPU process 時 A 黑約 0.47 秒，B 留著舊畫面，之後兩種都有約 0.5 秒網頁沒有內容。

### 第 7c 段（2026-12-22，同第 7b 段的機器）

開始時定的：已決定的事項第 90 到 93 條。

#### 第 1 步：thread 模式畫在 composition surface 的 handle 上

`viz_platform` 的 `windows/surface_host.rs`（視窗的樹，只在 UI thread）和 `windows/dcomp.rs`（presenter，只有 handle）；`shell` 的 `window.rs` 開視窗時建 `SurfaceHost`、Viz 結束後放掉。自動測是 `scripts/window_pixels.py`（第 93 條），接在 `test.py scenarios --window` 裡。

**和改之前的比**（`target/debug`，兩個執行檔輪流開，只有 `--in-process-gpu`）：

| | 改之前（visual） | 改之後（handle） |
| --- | --- | --- |
| CPU（一個核心的 %，4 次、每次 12 秒）：Browser、renderer | 34.7、12.0（共 46.6） | 35.5、11.0（共 46.5） |
| 叫網頁換顏色到螢幕上變色，動畫在跑（240 次）：p50、p90、p99 | 30.2、33.8、34.7 ms | 28.3、32.7、34.4 ms |
| 同上，網頁靜止 | 17.5、22.5、26.0 ms | 18.8、22.8、24.1 ms |
| 改大小時螢幕上內容的右緣落後視窗（約 1,890 次）：p50、p90、p99、最大 | 0、22、23、67 px | 0、22、23、45 px |
| `about:gpulost`（各 2 次） | 什麼都沒有約 92、96 ms | 舊畫面留約 150、136 ms，接著動 |

分不出差別，device 遺失時不再變黑，所以照第 92 條往下做第 2 步。

**mutation test**：10 條，都抓到（spec 在 `mutants-stage7c1.toml`）。沒做 mutation 的：關視窗時先放掉 `SurfaceHost` 再放掉視窗（`Running::shutdown`）：反過來也看不到差別，靠審查（`docs/test-gaps.md` 的 Windows `unsafe` 邊界那一條）。

**`window_pixels.py` 對改之前的執行檔**：每次都在 device 遺失那一步失敗（「the window went black」），所以它看得到畫面沒有上螢幕。WARP 上也過。

**檢查**：

- `test.py scenarios --window`：123 個都過，加上 pipe 的和 `pixels`；`WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 的 `gpu-lost` 過。
- `cargo test -p viz_platform -p viz -p shell`：`viz_platform` 25 個、`viz` 222 個、`shell` 135 + 19 個都過；`shell` 的整合測試 1,128 個跑了七次，每次 0 到 3 個失敗，看不出和這一步有關（下面）。
- `cargo fmt --check`；`cargo clippy -p viz_platform -p viz -p browser -p shell --all-targets -- -D warnings`；`sanity.py` 的 deps、spans、boundary、tla、unsafe、tests、numerics、docs；`scripts/viz_mode_test.py`。

**整套 `shell` 的整合測試裡 GPU process 結束又會超過 2 秒**：每次 1 到 11 行「gave up on the GPU process」（第 7a 段改完時三次都是 0），`automation_pipe::a_gpu_process_ends_as_machopo_does_whatever_viz_is_doing` 因此在七次裡失敗 3 次。同一天把改這一步之前的 commit（`42945918`）編出來輪流各跑三次，一樣：之前 7、8、9 行，之後 1、7、8 行（這六次那個測試都沒有剛好碰上），所以和這一步無關。失敗的那一次 GPU process 的結束碼是它自己的 0、不是被 kill 的，也就是它已經開始結束，2 秒內沒有結束完。單獨跑那個測試 10 次都過。量的（沒有平台視窗、`--gpu-process`，從叫 machopo 結束到 GPU process 不在）：

| 同時一直開、畫一張、關的 machopo | GPU process 結束 p50、p90、最大 | 啟動到第一張截圖 p50 |
| --- | --- | --- |
| 1 | 0.09、0.09、0.10 秒 | 0.77 秒 |
| 8 | 0.09、0.11、0.15 秒 | 0.92 秒 |
| 16 | 0.13、0.18、0.34 秒 | 1.65 秒 |
| 24 | 0.11、0.59、1.30 秒 | 3.54 秒 |
| 24，WARP | 0.12、0.30、0.68 秒 | 4.39 秒 |

所以是機器太忙時結束得慢（整套測試同時跑的 machopo 有約 20 個在 WARP 上畫、佔滿 CPU，見第 7a 段；第 2 步用 `--test-threads=8` 確認了）；為什麼 7a 那時三次都沒有、現在每次都有，沒有找到。改的是測試（2026-12-22 定的），不是 2 秒的上限：那個測試改看 GPU process 的結束碼是它自己的 0（被 kill 的不是），不看它 2 秒內在不在；`a_profile_is_written_as_machopo_ends` 也不算 GPU process 的那一行（7e 之後它在 Windows 上也會有 GPU process）。改完弄壞再試：GPU process 等 Viz 才結束（第 7a 段的 mutant）、上限縮到 1 µs，都抓到。改完再跑兩次整套，各有 6 行「gave up on the GPU process」，那個測試都過；失敗的是 3 個和 4 個，多出來的是 `automation_pipe::a_gpu_process_that_hung_is_ended_by_its_watchdog_and_another_draws` 兩次（截圖沒有回答；單獨跑 3 次都過【推論：它的 watchdog 只有 2 秒，忙的時候 GPU process 光建 device 就超過】）和 `images::animated_image_pauses_in_background_tab_and_resumes_on_activate` 一次。DWM 有沒有因為 machopo 的視窗愈用愈多也量了：開關 80 個視窗（visual 和 handle 各 40 個），`dwm.exe` 的 private bytes、handle 和 GPU 記憶體都沒變。同樣兩邊都有、和這一步無關的：`images::animated_image_repaints_idle_page_without_dom_mutations`（3 秒內等不到動畫的第二張）在輪流跑的六次都失敗、之前四次都過；`automation_pipe::the_machopo_domain_uses_the_window`（第 7a 段記過）。只在這一步的程式上各看到一次、沒有在之前的程式上看到的：`hot_paths::ten_frames`（少一則 `SharedImagePixelsReturned`）、`webdriver::a_session_with_a_hung_page_ends_in_time`（5.03 秒，上限 4 秒）、`unwanted_loads::an_img_given_another_src_and_a_link_taken_out_cancel_theirs`；三個都沒有平台視窗，走不到這一步改的程式，單獨跑各 5 次都過。都沒有改。

#### 第 2 步：GPU process 畫視窗

Browser 每啟動一個 GPU process 就從 `SurfaceHost` 拿新的一對 surface（`browser::GpuPresentation::connect`，現在可以說沒有東西給它畫：那一次啟動就失敗），handle 放在 `GpuInit` 的 `surfaces`（`ipc::platform_handle::PlatformHandle`，Windows 上可以和 `OwnedHandle` 互轉）；GPU process 的第一個 frame 之後說 `PresentationMsg::FirstFrame`，Browser 的 IO thread 換上去。`WindowsVSyncSource` 可以轉送。`--gpu-process` 可以開 Windows 的視窗，預設還是 thread（7e）。

**和 thread 模式比**（`target/debug`，同一個執行檔輪流開）：

| | thread | GPU process |
| --- | --- | --- |
| CPU（一個核心的 %，4 次、每次 12 秒）：Browser、GPU process、renderer | 35.2、沒有、12.1（共 47.3） | 2.8、33.9、13.2（共 49.9） |
| 叫網頁換顏色到螢幕上變色，動畫在跑（240 次）：p50、p90、p99 | 29.7、33.6、34.6 ms | 27.8、33.3、34.5 ms |
| 同上，網頁靜止 | 18.5、23.0、29.7 ms | 19.7、23.3、30.4 ms |
| 改大小時螢幕上內容的右緣落後視窗（約 1,800 次）：p50、p90、p99、最大 | 0、22、23、45 px | 0、22、45、68 px |
| `about:gpulost`（各 2 次） | 舊畫面留約 150、137 ms，網頁空白約 10 ms，接著動 | 舊畫面留約 137、163 ms，接著動 |
| 結束 GPU process（3 次） | — | 舊畫面留約 668、671、663 ms，3 次有 2 次網頁白約 9 ms，接著動 |
| private 記憶體（各 1 次）：Browser、GPU process、renderer | 1,177、沒有、42 MB | 45、1,142、43 MB |

改大小時一步是 22 px：GPU process 的 p99 落後兩步、thread 的一步，p90 以下一樣；第 7b 段量的兩種最大都是 68 px。Browser 不建 wgpu 的 instance（同第 82 條），process 裡沒有 `d3d12.dll` 和 AMD 的驅動。

**`window_pixels.py`**：`--gpu-process` 多了三件：GPU process 停住（`NtSuspendProcess`）時把視窗放大，舊畫面在原位、新露出來的是底色；結束 GPU process 兩次，換到新的之前每次讀約 90 到 100 遍都不黑；log 說 VSync 是轉送的、Browser 沒有載入 `d3d12.dll`。沒說 Viz 在哪裡時兩種模式都跑。WARP 上也過。

**mutation test**：16 條，都抓到（spec 在 `mutants-stage7c2.toml`）。

**順手修的**：

- `GpuHost::shutdown` 在 GPU process 徹底失敗、沒有退路之後不關 `GpuPresentation`：視窗銷毀時它可能還在（Linux 的 `DmabufHost` 也是）。新的測試 `gpu_process::a_gpu_process_with_nothing_to_draw_into_doesnt_start` 抓到的，改成一律關。
- `about:gpucrash` 在 Windows 上不再經過 Windows 的錯誤回報（WER）：`abort` 的 process 要等 WER 寫完 dump、有時還上傳給微軟才算結束。`windowless::a_gpu_process_by_default_that_cant_run_falls_back_to_viz_in_the_browser` 等 30 秒逾時一次，事件記錄裡那個 process 的回報從 11:44:12 到 11:45:02。現在和 Linux 跳過 core dump 一樣，當場以 `abort` 的結束碼結束；改完再跑，事件記錄裡沒有新的。renderer 的 `about:crash` 沒有改：第 7a 段記的 `discovery_tells_of_the_tabs`（200 ms 內沒結束就被 kill、說成 `killed`）多半是同一個原因【推論】。

**檢查**：

- `test.py scenarios --window --gpu-process`：123 個都過，加上 pipe 的和 `pixels`；沒說時（thread）的 `pixels` 兩種模式都過。
- `cargo test -p ipc -p protocol -p viz_platform -p viz -p browser -p shell`：除了 `shell` 的整合測試都過。`shell` 的整合測試（1,129 個）照 `cargo test` 的預設同時跑 32 個時有 5 個失敗，都是第 1 步記的那幾個；`-- --test-threads=8` 時花的時間差不多（51 到 70 秒，預設的約 50 秒），沒有一個 GPU process 結束超過 2 秒、也沒有退到 WARP 的：改 `about:gpucrash` 之前三次裡兩次全過、一次是上面 WER 的那個，之後三次全過。所以第 1 步記的那些失敗是同時跑太多，不是程式壞了。
- `test.py browser fuzz --side-by-side --jobs 2 --minutes 5`（ASan）：四個都沒有 crash、逾時或記憶體超過；`gpu_message` 12 萬次，`renderer_message` 8 萬次，`compromised_renderer` 1.3 萬次，`renderer_to_gpu` 6.7 萬次。
- `cargo fmt --check`；`cargo clippy` 對這六個 crate；`sanity.py` 的 deps、spans、boundary、tla、unsafe、tests、numerics、docs；`protocol_overview.py --check`。`scripts/fuzz_runner_test.py` 和 `scripts/metrics_test.py` 在 Windows 上本來就有失敗（檔名的冒號、直接執行 shell script），改之前一樣。
- Linux 和 macOS 的程式有改到（`GpuPresentation::connect` 的回傳、`GpuInit` 的欄位、`viz_main` 的 `WindowOutput`），在這台機器上編不了，沒有編過。

**人看的**（2026-12-22）：`machopo --gpu-process` 開著 `about:demo`，用滑鼠拖視窗的角放大縮小：順，沒有問題。那次的 log：VSync 是轉送的、用的是 RX 7900 XTX、沒有警告，GPU process 自己以 0 結束。

### 第 7d 段（2026-12-22，同第 7b 段的機器）

開始時定的：已決定的事項第 94 到 98 條；開始前的試驗在 `details.md` 的「Windows 的 GPU process 的 sandbox」。

#### 7d1 `sunaba`

`Policy::hand_over_initial_token()`：host 多給 child 一個第一條 thread 的 token 的 handle（可繼承的複本，只在啟動那一次），值放在環境變數 `SUNABA_INITIAL_TOKEN`。child 的第一條 thread `InitialToken::take()`（自己當場放掉），交給另一條 thread，那條 `give_to_this_thread()`（handle 當場關掉）、做完要做的、`lower()`。拿著它的型別不是 `Send`，丟掉時那條 thread 也放掉；別的 thread 呼叫 `lower()`、不是第一條的 thread 呼叫 `take()` 都是錯誤；沒拿的由 `lower()` 關掉。沒有開這個選項的 policy 和之前一樣，machopo 的 renderer 不開。

- 新的測試 3 個（`tests/it/windows.rs` 的 `initial_token`）：只有拿到的那條 thread 讀得到系統的檔案，降了或放掉之後都讀不到；上面的錯誤；降了之後沒有 token 的 handle（從外面數，沒降的有 1 個）。
- **mutation test**：13 條，都抓到（spec 在 `mutants-stage7d1.toml`）。測不到的寫在它的 `docs/testing.md`：放不掉 token 時結束 process，和複製不了 handle 時不啟動。
- `sunaba` 的檢查在 Windows 上都過（`cargo test` 和 clippy 帶與不帶預設 feature、`cargo fmt --check`、`sanity.py` 三項、`cargo doc`）；push 之後（`a730730`）它的 CI 三個平台都過（Windows 是 `windows-latest`）。
- `prototype/windows-gpu-sandbox/` 改成用這個，`ac-signed thread-token gpu` 每一步都行。
- machopo 換成它（暫時的 `[patch]`，`Cargo.lock` 已還原）：`cargo test -p ipc` 332 個、`shell` 的整合測試 1,129 個都過。第一次跑時 `Cargo.lock` 還釘著 0.1.3、`[patch]` 沒有生效，看到 cargo 的警告後重跑的。發版之後更新 `Cargo.lock` 要注意：`cargo update -p sunaba` 會順便把別的 crate 依賴的 `windows-sys` 從 0.61.2 改成舊版，只留 `sunaba` 那幾行。

#### 7d2 machopo

照第 94 到 98 條。`Cargo.lock` 換成 `sunaba` 0.1.4（只有它那兩行；`cargo update` 順便改的 `windows-sys` 沒有留）。

- **啟動**：`gpu_sandbox::sandbox()` 每次啟動給一份（`gpu_sandbox::windows::policy`：renderer 的那份，多 `allow_win32k()` 和 `hand_over_initial_token()`，不限制記憶體），`--allow-third-party-modules` 一起放行。
- **降權**：`GpuSandbox::OnceDeviceMade` 改成兩步：`BeforeDevice`（`CrGpuMain` 建 device 之前呼叫，Windows 在這裡拿到第一條 thread 的 token）回一個 `EnterSandbox`（建好之後呼叫，降權，之後才讀 renderer 的通道）；Linux 的第一步什麼都不做。device 建不起來時 `EnterSandbox` 直接丟掉，那條 thread 放掉 token。不是在 sandbox 裡啟動的、又沒有 `--no-sandbox` 的 GPU process 以 5 結束。
- **環境**：清單是 renderer 的那份加上 `WGPU_` 開頭的。用一個小的 debugger（斷點設在 `RtlQueryEnvironmentVariable`、`RtlExpandEnvironmentStrings`、`GetEnvironmentStringsW`）看 GPU process 的每個 DLL 問了哪些：wgpu 只有 `WGPU_DX12_PRESENTATION_SYSTEM`；AMD 的驅動只有 `SteamAppId`、`upc_product_id`（認遊戲用的）和它內建的 mimalloc 的選項；D3D 的都是測試用的名字；快取的目錄是從使用者的 profile 拿的，不是環境變數。C runtime 一次複製整份環境的（驅動和 DXGI 都有）看不出之後讀哪一個。只給清單之後，和給全部時一樣用得了 GPU。
- **trace 的檔案**由 Browser 開好交過去，和 renderer 用同一套（`renderer_sandbox::windows::hand_trace`）。
- **找不到 GPU** 而用 CPU 的 adapter 時多一行 warning，說兩個開關。

**做的時候才知道的**：

- debug build 的 shader 原本帶除錯資訊，系統的 shader 編譯器（FXC）要用系統的加密元件替它編號，在 AppContainer 裡用不了，建 device 就失敗（試驗用的小程式是 release，沒碰到）。Windows 上兩種模式都拿掉 wgpu 的 `InstanceFlags::DEBUG`，沒有人讀那些資訊；release 本來就沒有。
- 建 device 時 wgpu 自己編幾個 compute shader，所以驅動的 shader 編譯器和 `dxilconv.dll` 在降權之前就載入了。sandbox 裡多載入 `dxilconv.dll`，因為讀不到 D3D 的 shader 快取。
- **AMD 的「同名的執行檔最多 10 個有 device」在 sandbox 裡沒有了**（第 7a 段記的，退到 WARP 的原因）：同時開 14 個 machopo，sandbox 裡 14 個都用 GPU，`--no-sandbox` 時第 11 個起是 WARP。每個 AppContainer 看到的具名物件是自己的一份【推論】。
- macOS 上的 probe（`gpu_sandbox::probe`）從 `enter` 改回 `viz::GpuSandbox` 起就編不過（還在比對 `Ok(())`），順手改了；CI 沒有 macOS，沒有編過。
- `renderer_sandbox_windows` 找 renderer 的方法原本是「Browser 的 child 裡降到 Untrusted 的」，GPU process 也降了之後會找錯，改成問 Browser 哪些是 renderer。device 遺失的測試 Linux 和 Windows 共用，搬到 `gpu_sandbox.rs`。

**量的**（release，RX 7900 XTX，144 Hz；三種輪流跑）：

| | sandbox | `--no-sandbox` | thread |
| --- | --- | --- | --- |
| 啟動到第一個空白頁畫好（各 12 次，p50） | 265 ms | 543 ms | 528 ms |
| 其中：找到 adapter（從 Browser 開始算） | 86 ms | 380 ms | 386 ms |
| 第一次畫 15 種混合和濾鏡，`CrGpuMain` 超過 5 ms 的 frame 合計（各 6 次，p50） | 67 ms | 34 ms | 32 ms |
| CPU，動畫、1600×1000（各 4 次，一顆核心的 %，全部的 process） | 43.0 | 44.0 | 41.9 |
| 網頁換顏色到螢幕上變，有動畫（各 240 次，p50／p99） | 31.7／35.4 ms | 32.0／35.8 ms | 30.7／35.7 ms |
| 同上，靜止 | 15.3／24.0 ms | 14.9／24.5 ms | 14.6／24.3 ms |
| 畫圖的那個 process 的 private 記憶體 | 320 MB | 1,027 MB | 1,051 MB |
| 結束 GPU process，舊畫面停多久（各 13 次） | 約 200 ms（191 到 246） | 約 530 ms（517 到 552） | — |
| `about:gpulost`，舊畫面停多久（各 13 次） | 約 200 ms（換 process） | 約 60 ms（原地重建） | — |

- sandbox 裡少的約 300 ms 和約 700 MB 都在建 device 那一段，是驅動在外面多做了什麼，沒有查；CPU 和延遲分不出差別，少做的那些看不出影響。
- 沒有 shader 快取的代價是第一次用到每個 shader 時多花的那 33 ms，每個 GPU process 一次。
- 換 process 時網頁白約 10 ms 還在（第 7c 段記的；sandbox 裡外都有）。

**mutation test**：22 條，都抓到（spec 在 `mutants-stage7d2.toml`）。

**檢查**：

- `test.py scenarios --window --gpu-process`：123 個都過，`pixels` 也過（兩種模式，`--no-sandbox` 的也跑了）。`window_pixels.py` 原本遺失一次 device 之後再結束 GPU process 兩次；現在遺失 device 也換 process，第三次照設計就不再開，改成只結束一次。
- 結束 GPU process 另外連跑 20 次，都接著畫。前面 13 次裡有一次在新的 process 畫了之後約 0.6 秒，螢幕上視窗的位置變成別的顏色（`#ebebeb`，machopo 沒有用這個顏色）到量完為止：多半是別的視窗蓋住了【推論，沒有截圖】。
- `cargo test -p viz -p viz_platform -p browser -p ipc -p protocol` 和 `shell` 的單元測試都過。`shell` 的整合測試（1,137 個）同時 8 個跑三次，兩次全過，一次 `site_per_process::oopif_input_fast_path_click_border_padding_transform_opacity_zero_and_pointer_events_none_multi_process` 失敗；**照預設同時跑 32 個，三次全過，每次約 23 秒**（第 7c 段時約 50 秒、每次有幾個失敗），沒有一個在 WARP 上畫。所以第 7c 段那些失敗不只是同時跑太多：AMD 的上限讓超過 10 個的都用 CPU 畫，把 CPU 佔滿；sandbox 裡沒有這個上限。`docs/testing.md` 要人用 8 條 thread 的那一條拿掉了。
- 失敗的那個和這一段無關：它的 Viz 是測試的 process 裡的 thread，沒有 GPU process。測試在畫面畫好、瀏覽器已經收掉之後，才等透明的 iframe 的 click 送出的 `fetch('/hit-op0')`，那個請求還沒送出去時瀏覽器就收掉的話，等多久都不會來（讀程式看出來的，沒有重現）。沒有改。
- `cargo fmt --check`；`cargo clippy` 對 `shell`、`viz`、`browser`；`sanity.py` 八項；`protocol_overview.py --check`。
- Linux 和 macOS 的程式有改到（`GpuSandbox::OnceDeviceMade` 的形狀、`gpu_sandbox` 的 `end`、搬走的測試、macOS 的 probe），在這台機器上編不了，沒有編過。NVIDIA 和 Intel 的 GPU 沒有試。

### 第 7e 段（2026-12-22，同第 7b 段的機器）

開始時定的：已決定的事項第 99 到 101 條。

- **預設**：`GPU_PROCESS_BY_DEFAULT` 三個平台都是；`FALLS_BACK_WHERE_WINDOW_LACKS` 加上 Windows（`WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 時一開始就是 thread、記一行 warning）。視窗的樹建不起來時，預設的也用 thread。
- **退回時的畫面**（第 92 條）：`GpuPresentation` 多一個 `hand_over`（沒有 GPU process 了、這個 process 的 Viz 要接手），`close` 改成 Viz 結束時才叫。Linux 的 `hand_over` 和之前一樣關掉 GPU process 的子 surface；Windows 的什麼都不做，樹留著，thread 的 Viz 照樣 `connect` 拿新的一對 surface，畫好第一個 frame 才換（`window_fall_back`）。
- **有 GPU 卻用不了**（第 99 條）：Browser 會退時給 GPU process `--falls-back`；它找不到 GPU 時問 `viz_platform::windows::gpu_listed`（DXGI 列的、不是 WARP 的），有的話不降權、不畫，回報失敗（`EnterSandbox` 改成回 `Result`），Browser 照「啟動就失敗」退回。
  - 確認過 DXGI 在驅動載入不了時照樣列得出那張 GPU：試驗的小程式先載入 DXGI 和 D3D12 自己的 DLL、降權（之後什麼 DLL 都載入不了）再列，列出 RX 7900 XTX，wgpu 一個 adapter 都沒有。
  - 整條手動確認過：暫時改程式讓 GPU process 看不到 GPU。預設的記一行 error 說是哪張 GPU 和兩個開關、退回 thread、用 RX 7900 XTX 畫；`--gpu-process` 的記 warning、用 WARP 畫；`--gpu-process --no-sandbox` 的不說 sandbox。
- **工具**：`test.py scenarios --window` 在 Windows 上也預設設 `MACHOPO_GPU_PROCESS=1`；`bench.py raster --window` 也是。`window_pixels.py` 多兩種跑法：什麼都不給的預設（遺失 device 一次、結束 GPU process 兩次，第三次退回 thread，換過去之前不變黑，之後改大小也對、Browser 才載入 `d3d12.dll`），和預設加 `hwnd`。

**mutation test**：21 條，都抓到（spec 在 `mutants-stage7e.toml`）。第一次跑漏了一條（GPU process 不讀 `--falls-back`），補了 `gpu_sandbox_windows::a_gpu_process_that_cant_use_the_gpu_leaves_it_to_its_browsers_threads`（probe 當成找不到 GPU）和一條 mutation，再跑都抓到。

**量的**：照第 81 條，表記在 `rfcs/0012-speedometer/progress.md` 的「量測的紀錄」。canvas 的兩個 case 和 renderer 的 raster 一樣；Viz 畫一個 frame 捲動時多約 15%（0.57 對 0.50 ms）；啟動到第一個 frame 的視窗 505 對 731 ms，headless 245 對 526 ms。CPU、延遲和記憶體是第 7d2 段量的。

**整個第 7 階段的檢查**：

- `cargo test --workspace --no-fail-fast`：只有 `html` 的 `xml::billion_laughs_and_circular_entities_fail_fast` 失敗（要 2 秒內做完，這台單獨跑也要 5 到 7 秒）；`main` 的 `a124dcfd` 改掉了它慢的原因，`main` 的 CI 從那之後過，這個 branch 還沒有它。
- `test.py scenarios --window`：123 個都過，加上 pipe 的和 `pixels` 四種；`--in-process-gpu` 也是。`gpu-fallback` 在 Windows 的真視窗上第一次走到退回。
- `cargo fmt --check`；`cargo clippy --workspace --all-targets -- -D warnings`；`sanity.py` 八項；`protocol_overview.py --check`；`scripts/viz_mode_test.py`；量測工具的測試五個（`speedometer`、`blink_perf`、`raster`、`census`、`ipc`）。
- 預設的模式（GPU process，在 sandbox 裡）：`test.py reftest` 168 個都照預期，全部用 RX 7900 XTX 畫（第 7a 段約 20 個退到 WARP）；`test.py wpt` 的 `uievents`、`pointerevents`、`the-iframe-element` 和那個曾經差 128 個 pixel 的 `3dtransform-and-position-sticky-002.html`：19 項非預期，都是 `the-iframe-element` 從第 1 階段起記的那一批；`test.py boundary`（`ci`）84 個都照預期，`--explore 20` 都過。沒改到 Browser 收訊息的程式，沒跑 `browser fuzz`（第 7c2 段跑過）。
- push 之後的 CI（`7f91be6f`，Linux，這個 branch 第一次有 7a 到 7e）：lint（含 clippy）過；`cargo test --workspace` 兩個失敗，其他都過：
  - `html` 的 `billion_laughs`：同上。
  - `hot_paths::a_canvas_drawn_ten_frames`：`SharedImagePixelsReturned` 數到 9 則、不是 10 則。第 5d 段的 CI 上 `ten_frames` 也這樣壞過一次。是測試的錯：像素還回來的那一則在 GPU 忙時會晚於最後一個畫面，測試本來就把它數到 GPU 排空為止，但只認經過 Browser 的名字（`CompositorMsg::`），第 5d 段起測試的 GPU process 直接告訴 renderer（`CompositorFrameSinkClientMsg::`），不在裡面。在這台重現：暫時讓 `CrGpuMain` 還像素之前多等 40 ms，兩個測試三次都數到 9 則；改成兩種名字都認之後三次都過。
- macOS 的程式有改到（`GpuPresentation::hand_over`、`EnterSandbox` 回 `Result`、probe），沒有編過，CI 也沒有 macOS。NVIDIA 和 Intel 沒有試（第 100 條）。

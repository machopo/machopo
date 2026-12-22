# RFC 0250 的進度：GPU process

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-20
- 完成日期：2026-12-22
- 驗證平台：每個階段在它的平台上寫和跑
  - macOS 26、Apple M4、60 Hz 的螢幕（第 1 到 5 階段）
  - Fedora 45、kernel 7.3.9、AMD Radeon 890M（RADV，Mesa 26.3.2）、GNOME 的 Wayland（mutter 51.2）、24 個 CPU、2256×1504、scale 約 1.33、60 Hz（第 6 階段）
  - Windows 11 Home build 26300、i9-13900K（32 個邏輯 CPU）、AMD Radeon RX 7900 XTX（driver 32.0.32031.5009）、3840×2160 144 Hz、scale 1.5（第 7 階段）
- 沒有驗證的：
  - macOS 在第 6、7 階段改過共用的和 macOS 的程式之後，編過、跑過測試、reftest 和兩種情境（下面「跑過的」的「merge 之後」）；`boundary`、WPT、fuzz 和 `--in-process-gpu` 的情境從 5d 之後沒有再跑。
  - CI 只有 Linux。第 7 階段改到的 Linux 的程式只有 CI 跑過，沒有在有視窗的 Linux 上再跑。
  - NVIDIA 和 Intel 的 GPU 在 Windows 和 Linux 上都沒有試。有兩張 GPU、合成用的不是畫圖那張的機器也沒有（只用 lavapipe 看過那條路）。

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
| 7e Windows 的預設換過來 | ✅ | 2026-12-22 |

## 驗收

照 `README.md` 的「動機」的目標，依領域分組；括號裡的「第 N 條」是它的已決定的事項。mutation test 的結果在下面「做過的檢查」；spec 已刪，要看的話在 git 的歷史裡。

### process 和啟動

| 項目 | 怎麼驗證 |
| --- | --- |
| Browser 啟動真的 GPU process（測試把自己的執行檔再跑一次）：登記 sink、送 frame 和 shared image（像素放進通道的 region）、讀回截圖看像素；client 收到 Viz 對它說的（`BeginFrame`、像素還回來）；sink 的 client 的一端註冊時留著、invalidate 和沒送出去時放掉；machopo 結束時 GPU process 自己結束、不算失敗 | `cargo test -p browser --test it gpu_process::` |
| 沒有平台視窗的瀏覽器用 GPU process（`machopo --type=gpu`）畫：點得到網頁的元素（hit test 從 GPU process 來）、截圖是畫出來的；給錯執行檔時啟動失敗；不給時沒有 GPU process | `cargo test -p shell --test it windowless::viz_in_a_gpu_process_draws_the_window` |
| 開關：`--gpu-process`、`--in-process-gpu`、`--single-process` 的組合，互相衝突的是錯誤；有平台視窗時 `--gpu-process` 只在視窗顯示得出另一個 process 畫的時候行（macOS 查私有的 API，Linux 查 kernel 和 Wayland 的 compositor，Windows 查 DirectComposition），不行時以 2 結束、說少了什麼 | `cargo test -p shell --bin machopo where_viz_runs` |
| `SystemInfo.getProcessInfo` 列出 GPU process（`GPU`，Chrome 的寫法） | `cargo test -p shell --test it automation_pipe::the_process_info_tells_the_gpu_process` |
| Browser 的通道結束時 GPU process 不等 Viz 就以 0 結束，Viz 卡住時也是（第 86 條）；第一則訊息只收一次 | `cargo test -p viz --lib viz_main::`（`the_first_message_comes_once_and_then_the_browsers_going`、`the_gpu_process_waits_for_viz_till_its_browser_goes`）、`cargo test -p shell --test it automation_pipe::a_gpu_process_ends_as_machopo_does_whatever_viz_is_doing` |

### Browser 和 GPU process 之間的通道

| 項目 | 怎麼驗證 |
| --- | --- |
| 還沒跑起來的 GPU process 不在了、送了不是 Viz 的訊息、hit test 超過上限時是 Viz 畫不了（`GpuFailed` 一次），GPU process 當場 kill、不等；跑起來之後的見「重開、卡住、退回」 | `cargo test -p browser --test it gpu_process::a_gpu_process_gone_or_bad_is_viz_failing` |
| Viz 告訴 Browser 的（hit test 4,096 個 region、字串 1 KiB、截圖 `MAX_COPY_OUTPUT_BYTES`）和 Browser 告訴 GPU process 的（shared image 一塊 tile）有上限，超過的建不出來也讀不出來；每個 variant 過得去 | `cargo test -p protocol --test it boundary::`、`cargo test -p protocol --lib bounded::` |
| GPU process 送給 Browser 的任何訊息（照型別產生、名字大多是 Browser 告訴 Viz 的，或原樣的位元組）都不讓 Browser panic；Viz 失敗、壞訊息結束 GPU process，之後它送的沒有人收 | `cargo test -p browser --test it gpu_message_fuzz::`；`python3 scripts/test.py browser fuzz` |
| 不能附 handle 的 child 只在通道的設定和平台都讓它附時（Linux）給得了 host 一種 `PlatformHandle`；冒充檔案、通道的一端、帶 region 的核心訊息的結束那條通道 | `cargo test -p ipc --test it platform_handle_in_message::`、`endpoint_fuzz::seeds_run`；`python3 scripts/test.py ipc fuzz` |

### renderer 直連和授權

| 項目 | 怎麼驗證 |
| --- | --- |
| renderer process 送給 Viz 的照 Browser 告訴 Viz 的授權查（兩種模式都是）：sink 是那個 process 的才收；嵌的 surface（quad、hit test、等著的）要是給過的 token，撤銷之後還在路上的照收、frame 說聽到了才放掉；退休的 sink 的訊息丟掉，process 回 ack 之後再送的是壞訊息；Viz 查到的告訴 Browser、Browser 結束那個 renderer、Viz 之後丟掉它送的；process 的兩端都結束了 Viz 才忘掉它的授權 | `cargo test -p viz --lib -- sink_auth:: thread::`、`cargo test -p browser --test it renderer_process::`、`cargo test -p browser --lib -- render_process_host:: web_contents::` |
| GPU 是 process 時 renderer process 和它之間有自己的通道（Browser 啟動 renderer 時建、兩端分別交出去）：frame、tile 的像素（region 由 GPU process 給）和收回退休 sink 的 ack 直接到 GPU process，Viz 對它的 sink 說的從同一條通道回到 compositor thread、交給畫進那個 sink 的 local root；renderer 等 GPU process 有了它知道的授權才送，通道來之前、號碼對不上時留在自己這邊；通道上的壞訊息、不讀的 renderer 由 GPU process 告訴 Browser，Browser 結束它 | `cargo test -p protocol --lib frame_sink_channel::`、`cargo test -p viz --lib viz_main::`、`cargo test -p compositor --lib proxy_main::`、`cargo test -p browser --lib render_process_host::`、`cargo test -p browser --test it renderer_process::`、`cargo test -p browser --test it site_per_process::a_renderer_process_tells_viz_the_epoch_it_acknowledged`、`cargo test -p shell --test it automation_pipe::renderers_draw_by_their_own_channels_to_a_gpu_process` |
| GPU 是 process 時 renderer 的 frame 不經過 Browser 的 IO thread：renderer 從控制通道送 frame 或 ack 給 Browser 是壞訊息（`Channel`）；`ToGpu` 沒有 renderer 的訊息，`VizSender` 拒絕；建不出或交不出直連通道的 renderer 不啟動、已經起來的 process 被結束（第 8、18 到 20 條） | `cargo test -p browser --test it renderer_process::`、`cargo test -p protocol --test it boundary::what_the_browser_tells_a_gpu_process_is_its_message` |
| 一個畫面的路（幾則訊息、經過哪幾條 thread、複製幾次）在 GPU process 模式下數得到，和 thread 模式一樣多 | `cargo test -p shell --test it hot_paths::` |
| renderer 從直連通道送的任何訊息（照型別產生、sink 大多是給過的，或原樣的位元組），和 Browser 的授權交錯，都不讓 GPU process 的 IO thread panic；Viz 收下的只有給過它的 sink 的，回報的只有送的那個 process，Viz 還沒拿到授權就送來的被回報，renderer 聽到的授權號碼照順序 | `cargo test -p browser --test it renderer_to_gpu_fuzz::`；`python3 scripts/test.py browser fuzz` |
| 新分頁和新視窗的 sink 先向 Viz 登記、再給 renderer（第 87 條） | `cargo test -p browser --test it renderer_process::a_new_tabs_sink_is_registered_before_its_process_is_granted_it` |

### macOS 的視窗

| 項目 | 怎麼驗證 |
| --- | --- |
| 視窗由 GPU process 畫（第 25 到 30 條）：沒有 `NSApplication` 的 thread 建得出 `CAContext`，layer 的大小（點）、`contentsScale`、gravity、底色對；新的大小和 scale 跟著那個大小的 frame 送出，每一種 layer 的改動都 flush；Browser 那一半換 `CALayerHost`、只認翻轉的 layer | `cargo test -p viz_platform --lib macos::remote_layer::` |
| GPU process 告訴 Browser context 的號碼，Browser 記著最後一個；`Resize` 帶視窗自己的 scale（不是 `--scale`），只有 scale 變了也送 | `cargo test -p viz --lib -- a_resize_reaches_the_renderer_with_the_windows_scale a_presenter_is_told_the_windows_scale_with_its_size`、`cargo test -p browser --lib -- gpu_host:: web_contents::`、`cargo test -p shell --test it -- windowless::viz_is_told_the_windows_own_scale_with_the_outputs_size windowless::a_gpu_process_says_where_it_draws_the_window` |
| 內容真的上了螢幕、改大小時不上下跳（第 31 條） | 開 `machopo` 的視窗看（`docs/test-gaps.md` 的那一列寫了看什麼） |

### Wayland 的視窗

| 項目 | 怎麼驗證 |
| --- | --- |
| 視窗由 GPU process 畫（第 66 到 72 條）：用 Vulkan 畫進自己配的 dmabuf（最多 3 個、要用時才配），交給 compositor 時 buffer 都收得下、沒有協定錯誤；Browser 交出去之前查 compositor 會查的（大小、plane、modifier、是不是 dmabuf、號碼不重複、最多 3 個），destroy 過的和沒有的不能顯示；compositor 放掉的回到做它的 GPU process，三個都沒回來時跳過 frame、回來時要 Viz 重畫；換了 GPU process 時舊的 buffer 在被換下來之後才銷毀、它說的不算；compositor 的 feedback 只讀合成用的那張 GPU 上 XRGB8888 的 | `MACHOPO_WINDOW_TESTS=1 cargo test -p viz_platform --lib linux:: -- --test-threads=1`（開視窗的那個要這個環境變數，其他的沒有 compositor 時跳過） |
| Browser 告訴 GPU process 的：compositor 的 GPU 的 PCI 位址照 sysfs 和 wgpu 的寫法讀寫，modifier 不重複、沒有 INVALID、太多時 LINEAR 留著 | `cargo test -p protocol --lib gpu_channel::` |
| GPU process 選 compositor 合成用的那張 GPU（不選 CPU 的），device 共用給需要一樣的或什麼都不需要的視窗；Browser 說放掉的 buffer 交給 presenter，跳過 frame 之後回來的要 Viz 重畫 | `cargo test -p viz --lib -- gpu_context:: viz_main::` |
| Browser 把 GPU process 說的 buffer 交給視窗那一半，帶著是第幾個 GPU process；視窗那一半不收的是壞訊息，沒有視窗那一半的也是；Viz 失敗之後說的不算；結束、退回、一開始就起不來時關掉 | `cargo test -p browser --lib gpu_host::` |
| 視窗只開在有那個模式要的協定的 Wayland compositor 上（第 79 條）：沒有 compositor（X11 的 session）時哪一種模式都不開視窗、以 2 結束、說少了什麼，不提 `--in-process-gpu`；只少了 GPU process 要的（Linux 6.0 以前、dmabuf 不到第 4 版）時預設的和 `--gpu-process` 以 2 結束、提 `--in-process-gpu`，thread 的開得了；少了子 surface 要的先說；沒有平台視窗的照樣跑 | `cargo test -p shell --test it window_linux::`、`cargo test -p shell --bin machopo where_viz_runs`、`cargo test -p viz_platform --lib dmabuf_host::tests::a_window_needs_the_subsurfaces_globals_and_a_gpu_process_dmabufs_too` |
| GPU process 畫的視窗，Browser 不載入 GPU 的驅動（沒有 `libvulkan`、`libEGL`、`libgallium`），thread 模式和退回時才建 wgpu 的 instance（第 82 條） | `python3 scripts/test.py scenarios --window` 的 `pipe --window`（`automation_pipe::the_real_window_is_driven_the_same`）；退回的是 `gpu-fallback` |
| 畫面真的上了螢幕、位置和 scale 對，拖拉改大小跟得上 | 截圖在本機看、拖拉靠人看：開 `machopo` 的視窗（`docs/test-gaps.md` 的那幾列寫了看什麼） |

### Windows 的視窗

`pixels` 是 `scripts/window_pixels.py`（第 93 條），接在 `python3 scripts/test.py scenarios --window` 裡：從 DWM 讀視窗自己的內容，不是 Viz 讀回來的 frame，所以看得到畫面沒有上螢幕。四種跑法：`--in-process-gpu`、`--gpu-process`、什麼都不給的預設、預設加 `WGPU_DX12_PRESENTATION_SYSTEM=hwnd`。

| 項目 | 怎麼驗證 |
| --- | --- |
| 兩種模式都畫在 Browser 建的 composition surface 的 handle 上（內容和底色各一，第 90 到 92 條）：網頁的四個角和底色在對的位置，改大小之後也是；device 遺失時舊畫面留著、不變黑，之後接著畫 | `pixels`；`cargo test -p viz_platform --lib windows::`（`surfaces_are_drawn_into_again_after_the_device_is_lost`）；`cargo test -p shell --bin machopo windows_dcomp_defaults_enabled_and_respects_hwnd_override` |
| 每個 GPU process 拿新的一對 surface，畫好第一個 frame 才換上去：結束 GPU process 到換上新的之前不變黑；GPU process 停住時把視窗放大，舊畫面在原位、新露出來的是底色；GPU process 只說一次有第一個 frame，不在了的說的不算 | `pixels`（`--gpu-process` 和預設的）；`cargo test -p shell --test it windowless::a_gpu_process_draws_into_the_windows_surfaces_and_says_so_once`；`cargo test -p viz_platform --lib who_draws_the_window_next_is_shown_from_its_first_frame_on` |
| 沒有東西給它畫的 GPU process 那一次啟動就失敗；徹底失敗之後關掉給它畫的 | `cargo test -p browser --test it gpu_process::a_gpu_process_with_nothing_to_draw_into_doesnt_start` |
| VSync 是轉送的，GPU process 畫的視窗 Browser 不載入 `d3d12.dll`（退回之後才載入） | `pixels`（看 log 和 process 裡的 DLL） |
| 設了 `WGPU_DX12_PRESENTATION_SYSTEM=hwnd` 或視窗的樹建不起來時，預設的一開始就是 thread、記一行 warning（第 101 條） | `pixels`（加 `hwnd` 的那一種）、`cargo test -p shell --bin machopo where_viz_runs`；樹建不起來的靠審查（`docs/test-gaps.md`） |
| 用滑鼠拖拉改大小順不順 | 人看（下面「人看的」） |

### VSync

| 項目 | 怎麼驗證 |
| --- | --- |
| 視窗的 VSync 留在 Browser、每一拍送給 GPU process（第 24、30 條）：Viz 開始和不再需要 `BeginFrame` 時告訴 Browser、Browser 照著開關 display link（只在改變時）；display link 的一拍設了轉送就只送到那裡；拍子在共用時鐘上的時間換成 GPU process 的、間隔夾到螢幕有的範圍；不能轉送的來源 Browser 不留、GPU process 自己用 60 Hz；Viz 不在了 Browser 放掉 display link | `cargo test -p viz_platform --lib vsync`、`cargo test -p viz --lib viz_main::`、`cargo test -p browser --lib -- gpu_host:: web_contents::`、`cargo test -p browser --test it gpu_process::`、`cargo test -p ipc --test it time_ticks` |
| Wayland 的 VSync 能轉送，轉送了就不留在 Browser | `linux::tests::a_gpu_processs_window_is_shown_and_its_buffers_come_back`（要 `MACHOPO_WINDOW_TESTS=1`） |
| Windows 的 VSync 能轉送，轉送了就只送到那裡 | `cargo test -p viz_platform --lib forwarded_ticks_go_only_where_they_are_forwarded`；上面「Windows 的視窗」的 `pixels` |

### sandbox

| 平台 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| Linux、Windows | 進去之前不讀 renderer 的通道：之前給的拿著，進了才讀；啟動時就在 sandbox 的（macOS）和 `--no-sandbox` 的馬上讀 | `cargo test -p viz --lib viz_main::`（`a_renderers_channel_is_read_only_once_the_channels_are_opened`、`a_renderers_channel_is_read_once_the_gpu_process_is_in_its_sandbox`） |
| Linux、Windows | 進了 sandbox 的 GPU process 的 device 遺失時不在原地重建：Viz 說畫不了，Browser 換一個新的（log 說是被 kill，不是自己當掉），頁面重畫；`--no-sandbox` 的在原地重建、同一個 process | `cargo test -p viz --lib wgpu_renderer::drawing_tests::a_lost_device`、`cargo test -p shell --test it gpu_sandbox::a_gpu_process_that_loses_its_device_in_the_sandbox_is_started_again` |
| macOS | renderer 打不開任何 IOKit 的 user client：GPU 的 surface、輸入裝置、電源管理的都不行（第 38 條） | `cargo test -p shell --test it renderer_sandbox_macos::a_renderer_opens_no_iokit_user_client`；`sunaba` 的 `macos::an_iokit_user_client_is_opened_only_of_a_class_the_profile_allows` |
| macOS | GPU process 在 sandbox 裡（`main` 一開始就進，`--no-sandbox` 時不進），畫出來的和不在 sandbox 裡的一樣；打得開 GPU 和 IOSurface 的 IOKit user client，打不開輸入裝置、電源管理、keychain 的；找得到 Core Animation 和 window server，找不到偏好設定、pasteboard、字型、通知、keychain、analytics、隱私的服務；讀得到全域的偏好設定和執行檔，讀不到使用者的檔案和執行檔的目錄裡的其他東西；只寫得了 Metal 的快取裡 Metal 取的名字的檔案；碰不到網路、別的 process、共用記憶體；讀得到 Metal 問的 sysctl，讀不到認得出機器的；環境只有清單上的（第 33 到 37 條） | `cargo test -p shell --test it gpu_sandbox_macos::`、`cargo test -p shell --lib gpu_sandbox`、`cargo test -p viz_platform --lib the_user_cache` |
| Linux | 有別的 thread 在跑時也進得了：先起的 thread 一樣受限，讀路徑或 chroot 的 policy 拒絕 | `sunaba` 的 `a_multi_threaded_policy_holds_a_thread_that_was_already_running`、`a_multi_threaded_policy_closes_files_by_its_system_calls_alone`、`a_multi_threaded_policy_reads_no_path_and_doesnt_chroot` |
| Linux | 建好 device 之後才進，每一條 thread（驅動先建的也是）都是 `Seccomp: 2`、`NoNewPrivs: 1`，`--no-sandbox` 時都不是；畫出來的和不在 sandbox 裡的一樣（第 73 到 77 條） | `cargo test -p shell --test it gpu_sandbox_linux::every_thread_of_a_gpu_process_that_draws_is_in_the_sandbox` |
| Linux | policy（在呼叫的 thread、進去之前起的 thread、之後起的 thread 上試）：不開檔案、不看路徑（每個帶路徑的 system call 都回 `EACCES`，不結束）；連到 process 外面的、建 process 的、送 signal 給別人的以 `SIGSYS` 結束、stderr 說是哪一個；ioctl 只放行 DRM、dma-buf、udmabuf、NVIDIA 的類別和 `TCGETS`、`TCGETS2`；Mesa 的 worker 改排程的三個回 `EPERM`；`fallocate` 只放行挖洞 | `cargo test -p shell --test it gpu_sandbox_linux::` |
| Linux | 環境只有清單上的：renderer 的那份、圖形的開關的開頭、`HOME` 和 `XDG_` 的目錄；沒有秘密，沒有 `WAYLAND_DISPLAY`、`XDG_RUNTIME_DIR`（`--no-sandbox` 的也是） | `cargo test -p shell --test it gpu_sandbox_linux::a_gpu_process_has_only_the_listed_part_of_its_browsers_environment`、`cargo test -p shell --lib gpu_sandbox::` |
| Windows | 第一條 thread 的 token 只有拿到它的那條 thread 用得了，降了或放掉之後都讀不到系統的檔案 | `sunaba` 的 `initial_token`（`tests/it/windows.rs`） |
| Windows | 啟動時就在自己的 AppContainer、lockdown 的 token 裡，畫過之後是 Untrusted，和 renderer 一樣的限制、只多放行 win32k，畫出來的和 `--no-sandbox` 的一樣；只載入 Microsoft 簽的 DLL（`--allow-third-party-modules` 時放行）；不開檔案、不起程式、不開別的 process（在降權的 thread、第一條 thread、之後起的 thread 上試），不連網路；trace 的檔案由 Browser 開好交過去；環境只有清單上的；不是在 sandbox 裡啟動的、又沒有 `--no-sandbox` 的以 5 結束（第 94 到 98 條） | `cargo test -p shell --test it gpu_sandbox_windows::`、`cargo test -p shell --lib gpu_sandbox` |

### 重開、卡住、退回

| 項目 | 怎麼驗證 |
| --- | --- |
| 跑起來之後才不在的 GPU process（當掉、被 kill、送了壞訊息、不讀通道、說 Viz 畫不了）由一個新的取代（第 40、41 條）：說過用什麼 GPU 畫才算跑起來，之前就不在的不重開；最近的第 3 次不重開，每 5 分鐘原諒一次；「Viz 畫不了」一條通道只說一次、是最後一則；新的畫進原本的輸出（大小、scale、底色）；等著的截圖拿到 `None`，舊的說的（`GpuInfo`）不算了；display 的拍子停到新的要 | `cargo test -p browser --lib gpu_host::`、`cargo test -p browser --test it gpu_process::a_gpu_process_that_crashed_is_started_again_and_draws` |
| 每一份 `VizSender` 共用往 Viz 的路，重開時換到新的；machopo 結束和最後一次失敗時換成不在了：之後每一份送的都立刻失敗、VSync 不轉送，仍記得它是 process，之後才啟動的 renderer 沒有直連的通道就不啟動（第 43 條） | `cargo test -p protocol --lib viz::tests::a_way_to_viz_gone_for_good_is_gone_for_every_copy`、`cargo test -p browser --lib gpu_host::`、`cargo test -p browser --test it renderer_process::a_renderer_with_no_channel_to_the_gpu_process_doesnt_start` |
| 新的 GPU process 照順序被告知 Viz 該記得的（第 44 到 46、51 條）：`GpuInit`；視窗的 UI 的 sink 和它嵌的；每個分頁的 sink（和重開前登記著的一樣）在 hierarchy 之前；每個 renderer process 的授權從 0 數，sink 在嵌入之前，還沒 ack 的退休先給再退休，撤銷過的 parent 先說撤銷到第幾號；之後 renderer 拿到新的通道，帶著授權的數目。新的 Viz 收到撤銷之前畫的、嵌了它不認得的 surface 的 frame 時丟掉，不當壞訊息 | `cargo test -p browser --lib -- host_frame_sinks:: render_process_host::`、`cargo test -p browser --test it -- site_per_process::a_gpu_process_started_again site_per_process::a_renderer_process_tells_viz_the_epoch_it_acknowledged renderer_process::a_renderer_is_given_a_channel_to_a_gpu_process_started_again_with_its_grants`、`cargo test -p shell --test it browser_view::a_gpu_process_started_again_is_told_the_windows_sink_again`、`cargo test -p viz --lib sink_auth::` |
| renderer 在新的通道上重畫全部，Browser 的 UI 也是：舊通道的晚到的不算、等著它的丟掉、最後的 ack 重送；不指定 local root 的 `ContextLost` 交給每個 local root；compositor 重新要 `BeginFrame`；renderer 還是原來的 process | `cargo test -p protocol --lib frame_sink_channel::`、`cargo test -p compositor --lib -- proxy_main:: single_thread_proxy::`、`cargo test -p shell --test it automation_pipe::renderers_draw_again_by_new_channels_to_a_gpu_process_started_again`、`python3 scripts/test.py scenarios gpu-crash` |
| `about:gpucrash` 讓 GPU process 當掉（Viz 是 thread 時不做），`about:gpulost` 讓 Viz 的 GPU device 遺失；只在使用者自己導覽時，不導覽（第 47 條） | `cargo test -p browser --test it navigation::the_gpu_`、`python3 scripts/test.py scenarios gpu-crash gpu-lost`（加 `--in-process-gpu`、`--window` 各一次） |
| GPU process 的 watchdog 看 Viz 的兩條 thread（第 42、52、84 條）：一條 thread 在一個工作裡、到下一次檢查還在同一個的就是卡住，以 6 結束 process；等下一件事時不在工作裡，`CrGpuMain` 建 device 和關掉 renderer 時在；晚了 5 秒以上的檢查不算，睡過之後的下一次等兩倍；丟掉 watchdog 時它當場停 | `cargo test -p viz --lib -- gpu_watchdog:: thread::`、`cargo test -p ipc --test it time_ticks`；真的睡過之後靠審查（`docs/test-gaps.md`） |
| `about:gpuhang` 讓 GPU process 的 `CrGpuMain` 卡住，watchdog 結束它，Browser 換一個新的、頁面重畫，log 說是卡住（`hung=true`）；Viz 是 thread 時不做 | `cargo test -p shell --test it automation_pipe::a_gpu_process_that_hung_is_ended_by_its_watchdog_and_another_draws`、`cargo test -p browser --test it navigation::the_gpu_` |
| 開關（第 53 條）：`--gpu-watchdog-timeout-seconds=N`（從 1 開始的整數秒）、`--disable-gpu-watchdog`，一起給是錯誤；Browser 寫在 GPU process 的命令列上（預設的不寫），GPU process 讀回來；每種 build 都開 | `cargo test -p shell --bin machopo watchdog`、`cargo test -p shell --lib gpu_watchdog::`；端到端的同上一列（2 秒的期限在預設的 25 秒之前結束它） |
| 預設的 GPU process 退回 thread 模式（第 40、41 條）：最近第 3 次當掉、還沒說 `GpuInfo` 就失敗、重開時或啟動時開不起來，Viz 回到 Browser 的 process 裡（照那時的輸出、大小、scale 和底色），這次執行不再開 GPU process，log 說一次原因；原本的 display 放掉、VSync 不再轉送；往 Viz 的每一份送端換成佇列；之後再失敗、或 Browser 裡的 Viz 做不出時 machopo 結束；`--gpu-process` 要的不退 | `cargo test -p browser --lib gpu_host::`、`cargo test -p browser --test it gpu_process::a_gpu_process_none_starts_again_in_place_of_falls_back_without_its_display`、`cargo test -p shell --bin machopo where_viz_runs`、`cargo test -p shell --test it windowless::a_gpu_process_by_default_that_cant_run_falls_back_to_viz_in_the_browser`、`python3 scripts/test.py scenarios gpu-fallback` |
| 退了之後已經在跑的 renderer process 改經過 Browser 送（第 54 條）：授權不編號地重送、Browser 給 tile 的 region，renderer 關掉舊的通道、丟掉等著的、先送最後的 ack，之後來的通道不接；context lost 之後同一個 renderer 把頁面全部重畫；之後才啟動的 renderer 從一開始就經過 Browser；renderer 結束時 Viz 知道它的通道結束 | `cargo test -p protocol --lib -- frame_sink_channel:: viz::tests::a_way_to_viz_bound_to_a_queue_sends_there_from_every_copy`、`cargo test -p browser --test it renderer_process::once_no_gpu_process_runs_renderers_send_by_the_browser` |
| 真視窗的退回，三個平台（第 80、92 條）：當掉三次之後 Viz 在 Browser 的 process 裡畫，點得到，改大小之後照新的大小排版 | `python3 scripts/test.py scenarios --window gpu-fallback`；Windows 另外由 `pixels` 看換過去之前不變黑、之後改大小也對；macOS 和 Linux 的畫面真的換過來靠人看：開 machopo 的視窗打三次 `about:gpucrash`（`docs/test-gaps.md` 的那幾列寫了看什麼） |
| Windows 上機器有 GPU、GPU process 卻用不了時（第 99 條）：預設的不降權、不畫，回報失敗，Browser 照「啟動就失敗」退回 thread；`--gpu-process` 的記 warning、用 WARP 畫 | `cargo test -p shell --test it gpu_sandbox_windows::a_gpu_process_that_cant_use_the_gpu_leaves_it_to_its_browsers_threads`；`cargo test -p viz --lib the_adapter_is_the_one_asked_for`、`cargo test -p browser --test it gpu_process::a_gpu_process_that_isnt_to_draw_with_its_device_fails_as_it_starts`；整條手動試過一次（下面「找到的問題」的 Windows） |

### 預設和工具

| 項目 | 怎麼驗證 |
| --- | --- |
| 什麼都不給時照平台的預設（第 48、56 條）：三個平台上開視窗和沒有平台視窗的都是 GPU process；視窗顯示不出另一個 process 畫的時，macOS（少了私有的 API）和 Windows 的預設一開始就是 thread、記一行 warning 說為什麼，Linux 不開視窗 | `cargo test -p shell --test it automation_pipe::told_nothing_viz_runs_where_the_platform_has_it`、`cargo test -p shell --bin machopo where_viz_runs` |
| 情境、reftest、WPT 用 GPU process 跑，結果和 thread 一樣 | `python3 scripts/test.py scenarios`、`python3 scripts/test.py reftest`、`python3 scripts/test.py wpt <目錄>`（沒給選項就是 GPU process），和同樣加上 `--in-process-gpu` 的 |
| 真視窗用 GPU process 跑整套情境，和 thread 模式一樣過；VSync 沒送到、buffer 沒回來時畫不出新的 frame，情境會失敗 | `python3 scripts/test.py scenarios --window`、同樣加上 `--in-process-gpu` |
| 每個跑 machopo 執行檔的地方明確設 Viz 在哪裡（第 49、56 條）：`test.py` 沒給選項時設 `MACHOPO_GPU_PROCESS=1`（`--single-process` 沒有 GPU process，照預設），`--gpu-process` 和 `--single-process` 一起給時擋下；啟動 machopo 的 cargo test 沒給的加 `--gpu-process`；`windowless` 的測試用 machopo 執行檔當 GPU process；`bench.py` 的工具給 `--gpu-process`（`--in-process-gpu` 時 thread），不認得的舊版本不給，記憶體的合計算進 GPU process 的，報告寫明 Viz 在哪裡；`nightly.yml` 手動開始時可以選 thread | `python3 scripts/viz_mode_test.py`、`python3 scripts/bench/speedometer/speedometer_test.py`、`python3 scripts/bench/raster/raster_test.py`、`python3 scripts/bench/ipc/ipc_test.py`、`cargo test -p shell --test it`（`automation_pipe::the_process_info_tells_the_browser_and_each_renderer`、`trace::`、`hot_paths::` 看得到 GPU process） |
| process 邊界的壓力測試在 process 模式下照預期（Viz 的記憶體不算在 Browser 的） | `python3 scripts/test.py boundary`、`python3 scripts/test.py boundary --explore 20` |

## 做過的檢查

### mutation test

24 份 spec，一共 567 條，每一段在它的平台上跑。「第一次沒抓到」是補測試之前的；最後還沒抓到的都寫了原因。

| 段 | 條數 | 第一次沒抓到 | 沒抓到的和補上的 |
| --- | --- | --- | --- |
| 1 | 41 | 1 | GPU process 收第二則 `INIT`：Browser 只送一次，當時沒有假的 Browser 拿著通道的另一端。7a 的 `viz_main::` 測到了、抓到。測試因此先補的：假的 GPU process 在通道結束時不自己結束（不然「不 kill」看不出來）；給錯執行檔時啟動失敗（不然 GPU process 被忽略時一樣過） |
| 2a | 49 | 3 | 都補了、抓到：退休 sink 時不放掉它的嵌入（ack 時另外整理一次表，是重複的；改成只為現有的 sink 記、拿掉那次整理）；給回來的 token 還佔著撤銷的清單的一格（清單滿時守規矩的 process 會被當成超過上限）；被拒絕過的 process 再告訴 Browser 一次 |
| 2b | 36 | 4 | 另外 2 條要等到逾時（900 秒）才算抓到，測試改成最多等 30 秒。補了 1 條：renderer 的 main thread 不把 ack 告訴 Viz。`ChildInit::gpu_process` 一律是 false 的在 2c 抓到（控制通道上的 frame 變成壞訊息之後）。剩 2 條沒抓到：Browser 告訴 renderer 的授權號碼一律是 0、renderer 不理那個號碼，只在 renderer 的訊息比授權先到 GPU process 時才錯，看不到（`docs/test-gaps.md`） |
| 2c | 10 | 0 | — |
| 3a | 28 | 0 | — |
| 3b | 23 | 0 | 另有一條等價、拿掉了：`shutdown` 一開始先放掉螢幕的 VSync，最後的 `viz_gone` 也放掉它。改成只在 `viz_gone` 放 |
| 4a | 6 | 0 | — |
| 4b | 25 | 0 | — |
| 5a | 57 | 6 | 都補了、抓到。怎麼漏的：測試頁只有純色的背景，compositor 畫成單色的 quad、不用 shared image，沒有 context lost 也畫得出來；新通道的授權數目只在 GPU process 先收到 frame 時看得出來；最後一次失敗之後 machopo 本來就要結束；UI 只在用手拖拉時要 `BeginFrame`；情境看不到工具列；一個測試在 process 被拒之後才試 |
| 5b | 34 | 2 | 1 條是 Browser 把卡住的結束碼看反：測試只看 log 有沒有 `hung=true`，改成照順序看兩行，抓到。另 1 條是 mutation 自己編不過，改好就抓到 |
| 5c | 24 | 2 | renderer 沒把 context lost 交給 compositor：`shell` 的測試抓不到，改由 `renderer_process::once_no_gpu_process_runs_renderers_send_by_the_browser` 抓（先等頁面畫好、renderer 閒下來再讓它退）。另 1 條等價：退的時候 Browser 不先給 tile 的 region，`ipc` 會自己要，只多等一趟來回（`docs/test-gaps.md`） |
| 5d | 19 | 1 | GPU process 給 Browser 留著那一端的 sink 的訊息不在 trace 裡：那一段不該有（會數兩次），程式和那條 mutation 一起拿掉 |
| 6a | 3 | 1 | Linux 上讀的是 `CLOCK_MONOTONIC`：機器醒著時兩個時鐘走得一樣，測試不能讓機器睡（`docs/test-gaps.md`） |
| 6c | 18 | 1 | 等價：沒讓它附的通道上 child 也附得上，core 照樣拒絕（`docs/test-gaps.md`） |
| 6d | 42 | 5 | 4 條補了、抓到：換了 GPU process 時舊的 buffer 留著、feedback 讀別的格式的（測試裡兩種格式的 modifier 剛好一樣）、一開始就起不來時不關、Browser 不把放掉的 buffer 告訴 GPU process（換成會等新的 frame 的情境 `canvas-animation`）。1 條等價：沒有 plane 的 buffer 由下一個檢查拒絕 |
| 6e1 | 9 | 0 | — |
| 6e2 | 27 | 0 | — |
| 6f | 22 | 3 | 都沒抓到（`docs/test-gaps.md` 的 Linux 的視窗退回那一列）：`--gpu-process` 的視窗也退回（情境裡沒有當掉三次的 `--gpu-process` 的視窗）；退回時、一開始就是 thread 時 presenter 拿另一個 extent，共 2 條（截圖是 Viz 讀回來的，看不到 compositor 照子 surface 的 viewport 裁掉的） |
| 7a | 12 | 3 | 都沒抓到：Windows 上兩個時鐘讀錯的 2 條，和 6a 的一樣（`docs/test-gaps.md`）；1 條等價：通道結束時不放掉第一則訊息的那一端，handler 放掉時它跟著放掉 |
| 7c1 | 10 | 0 | `pixels` 對改之前的執行檔每次都失敗（device 遺失時視窗變黑），所以它看得到畫面沒有上螢幕 |
| 7c2 | 16 | 0 | — |
| 7d1 | 13 | 0 | — |
| 7d2 | 22 | 0 | — |
| 7e | 21 | 1 | GPU process 不讀 `--falls-back`：補了 `gpu_sandbox_windows::a_gpu_process_that_cant_use_the_gpu_leaves_it_to_its_browsers_threads`（probe 當成找不到 GPU）和一條 mutation，抓到 |

沒做 mutation、只靠審查或人看的：

- 畫面有沒有上螢幕：macOS 的 `flush()` 裡真的呼叫 `CATransaction::flush()`、掛上 `CALayerHost`、把視窗的 VSync 交給 GPU process（不交時它用自己的 60 Hz，60 Hz 的螢幕上看不出來）；Linux 的 sync_file、semaphore、queue family 的交出和拿回的每一步（畫面多半照樣對）；Windows 關視窗時先放掉 `SurfaceHost` 再放掉視窗。
- 只在失敗時才走到的：macOS 少了一個私有的 API 時的訊息；Linux 進不了 sandbox 時以 5 結束；`run_gpu_process` 在 Viz 畫之前進 sandbox 的那一步；別家驅動要的；`sunaba` 放不掉 token 時結束 process、複製不了 handle 時不啟動；kernel 不肯同步 thread 時的錯誤。
- Browser 建出直連通道、但交給 renderer 時送不出去（renderer 剛啟動就不在了）：和建不出通道走同一條路，做不出那個時間點。
- 丟掉 `GpuWatchdog` 時叫醒它的等待：弄壞時測試卡住，只能等逾時。

### 找到的問題

#### 授權、重開和退回

- **renderer 在新的 GPU process 上不重畫**（5a，`gpu-crash` 情境發現）：renderer 的 IO thread 送的不指定 local root 的 `ContextLost` 被 compositor thread 當成沒有去處的訊息丟掉。改成交給每一個 local root。
- **compositor 在新的 Viz 上不要 `BeginFrame`**（5a）：context lost 之後想要的和之前一樣，「只在改變時說」就不說，新的 Viz 沒被要過。改成 context lost 時一定說一次。
- **GPU process 不在了之後 `is_process` 變成 false**（5a）：那時才啟動的 renderer 被當成 thread 模式的、沒有通道照樣啟動。往 Viz 的路換成不在了時記得它原本是 process。
- **新分頁有時整頁不畫**（7a，`--gpu-process` 下 `hot_paths::ten_frames` 單獨跑 6 次壞 2 次）：主 frame 的 sink 先給 renderer、之後才向 Viz 登記，直連的 renderer 的第一則可能比登記先到，Viz 丟掉。改成先登記再給（第 87 條）。
- **GPU process 結束要超過 2 秒**（7a）：通道結束時它等 GPU 做完、放掉 device，機器忙時 Browser 放棄等、kill 掉它，整套 `shell` 的整合測試每次有 5、6 行「gave up on the GPU process」。改成不等 Viz（第 86 條），之後三次都沒有。
- **GPU process 徹底失敗之後視窗那一半沒有關**（7c2）：沒有退路時 `GpuHost::shutdown` 不關 `GpuPresentation`，視窗銷毀時它可能還在（Linux 的 `DmabufHost` 也是）。改成一律關。
- **`about:gpucrash` 的 process 很慢才算結束**：Linux 上有 core 的收集器時要等它讀完記憶體（半分鐘以上），先設成不 dump core（5a）；Windows 上 `abort` 要等 Windows 的錯誤回報（WER）寫完 dump、有時還上傳（一次從 11:44:12 到 11:45:02），改成當場以 `abort` 的結束碼結束（7c2）。renderer 的 `about:crash` 沒有改。
- 還沒說 `GpuInfo` 就當掉的不重開（第 40 條），所以輸入 `about:gpucrash` 的情境和測試要先等它畫過一次。

#### macOS

- **Core Animation 的 transaction 要自己送**（原型）：GPU process 的 thread 沒有 run loop，隱含的 transaction 一直沒送出去，整片是 Browser 的 view 的底色。每次改 layer 和 present 之後 `CATransaction::flush()`。
- **改大小時內容上下抖**（3a，使用者看到的）：Core Animation 照 layer 自己那棵樹決定 gravity 的上下，GPU process 的 layer 是 context 的根、沒有翻轉，Browser 那邊宿主的翻轉不算。實作時當成翻轉的、用了 `kCAGravityBottomLeft`，layer 的大小和 frame 沒有同時上螢幕的那一兩格，舊的 frame 貼到下緣：錄影 414 格有 60 格不在原位，往上最多 80 px、往下最多 22 px。改成照 `contentsAreFlipped()` 取。單元測試和情境的截圖都看不出來。
- **`Resize` 帶的 scale 是視窗的，不是排版的**（3a）：真視窗的情境用 `--scale 1`，用排版的在 Retina 上會放大兩倍。
- **IOKit**：sandbox 在服務決定了 user client 的 class 之後才問，所以 type 不對的連 sandbox 都不問，`(deny default)` 下開 `IOAccelerator` 的 0 回的是 unsupported，測試要用開得了的 type（這台是 5 和 7）。照 class 找服務不受 `(deny default)` 擋，找不到在 sandbox 裡外一樣。這台沒有 `IOHIDSystem`，輸入裝置用 `IOHIDDevice`。
- **profile 要放行的**（4b）：用 `(allow (with report) default)` 記 273 個 GPU process 用到的，再換成 `(deny default)` 一條一條加。report 模式漏報 XPC 的服務（`MTLCompilerService`），擋下時才看得到。
  - 少了就壞的：`MTLCompilerService`（建 device 失敗，「Parent device is lost」）；執行檔和它的目錄本身（IOSurface 連線時 CoreFoundation 要 main bundle，擋掉時在 `__CFCheckCFInfoPACSignature` 裡 SIGSEGV）；IOKit 的屬性（renderer 的 profile 有擋；GPU process 會找不到 adapter，被擋的是 `AppleARMIODevice` 的 `supports-apt`）；`AGXDeviceUserClient`、`IOSurfaceRootUserClient`。
  - 用到的還有：Core Animation 的 render server 和 `windowserver.active`、`opendirectoryd.libinfo`、`bsd.dirhelper`、`coreservicesd`、`launchservicesd`；`/System/Library/Extensions`、`/System/Library/PrivateFrameworks`、全域的偏好設定；sysctl 的 `hw.memsize`、`kern.hv_vmm_present`、`kern.osproductversion`、`hw.perflevel` 開頭的。
  - 擋掉照樣畫得出來的：`kern.bootargs`、`kern.willshutdown`、`analyticsd`、`tccd.system`、`diagnosticd` 和它的設定、`cfprefsd` 和它的共用記憶體、`opendirectoryd.membership`、執行檔的目錄的 sandbox extension。
  - Chromium 放行、這台用不到所以沒放的：Mach 服務 `cvmsServ`、`gpumemd`、`SecurityServer`、`PowerManagement`、`tsm.uiserver`；IOKit 的 `IOHIDParamUserClient`、`RootDomainUserClient`、`IOSurfaceSendRight`；`/Library/GPUBundles`、`user-preference-read`、`ipc-posix-shm`。
- **環境**（4b）：GPU process 問了 507 個名字。只有它讀的是 Metal 的（`MTL_`、`METAL_`）、GPU 驅動和 shader 編譯器的（`AGX_`、`AGC_`）、Core Animation 的（`CA_`，約 280 個）；`FRAMEPACING_` 開頭的三個沒有加進清單。沒有 `HOME` 時 CoreFoundation 照使用者的紀錄找。
- 剛編好的執行檔第一次執行，到第一個 frame 要 2,567 ms（之後 96 ms），和 Viz 在哪裡無關：複製到新的地方、用 thread 模式跑也一樣（2,458 ms）。
- 螢幕鎖著時真視窗的情境不準：視窗當不了 key window，要焦點的 13 個失敗。同一個動畫，process 模式的 GPU process 還在畫，thread 模式沒有 present，為什麼沒有查。

#### Linux

- **`DMA_BUF_MAGIC` 抄錯**（6d）：寫成 `0x444d4241`，正確的是 `0x444d4142`（`/usr/include/linux/magic.h`），Browser 把每個 buffer 都當成不是 dmabuf。錯誤的說明帶上了 `f_type`。
- **LINEAR 的一行要對齊 256 bytes**（原型，llvmpipe）：沒有對齊時 `create_immed` 就收到協定錯誤 7、整條 Wayland 的連線斷掉、machopo 結束。
- wgpu-hal 不開 `VK_KHR_external_semaphore_fd`，`QUEUE_FAMILY_FOREIGN_EXT` 要 `VK_EXT_queue_family_foreign`（原型漏了），都用 `open_with_callback` 多開（6d）。
- thread 模式的 swapchain（Mesa 的 WSI）交給 compositor 的和 GPU process 的一樣：dmabuf、`create_immed`、同一個 modifier（`0x2000000104abb04`）、兩個 plane 的 stride（5632、1536）和 offset。不一樣的是 4 個 buffer、每個 surface 的 feedback 和 explicit sync（`wp_linux_drm_syncobj_v1`）。
- **這台看不出不同步會怎樣**（原型）：不同步的對照組每次交出去時都還有沒好的 write fence，每個 frame 換一種底色的 12 張截圖照樣都對。
- **Mesa 在進了 sandbox 之後要的**（6e2）：worker thread（`util_queue`）開始時呼叫 `sched_setscheduler`、`setpriority`、`sched_setaffinity`，不列就被 `SIGSYS` 結束，一個一個補上才看到下一個；回 `EPERM` 它照常跑。lavapipe 放掉記憶體時用 `fallocate` 在自己的 memfd 上挖洞。之後被拒的只有 Mesa 的快取（建目錄約 100 次、開檔十來次，都在第一秒），沒有 `socket`、`connect`。
- 進 sandbox 時已經有 Viz 的 thread、Mesa 的 9 條，和 wgpu 的 GL 後端列 adapter 時 EGL 起的 `cs0`、`gdrv0`、`gl0`；進了約 1 ms 之後 Mesa 起 `disk$`。所以要一次套到每一條 thread。
- **RADV 在 sandbox 裡建 device 失敗的路上自己當掉**（6e2），所以 device 遺失時不在原地重建、換一個 process。
- 這台開機之後睡過，`CLOCK_BOOTTIME` 比 `CLOCK_MONOTONIC` 多 5,000 秒：兩個時鐘真的差在睡眠（6a，watchdog 看機器睡過沒有的依據）。
- **Browser 開視窗時一律建 wgpu 的 instance**（6f，量啟動時發現）：載入 13 個 Vulkan 的 ICD 和 EGL，用不到。改成 thread 模式才建（第 82 條）。

#### Windows

- **AMD 的 D3D12 驅動讓同一個執行檔名稱的 process 最多 10 個有 device**（7a）：第 11 個起 `D3D12CreateDevice` 回 `0x887A0005`（`DXGI_ERROR_DEVICE_REMOVED`），machopo 就在 WARP 上畫。不經過 wgpu 也一樣；驅動在每個成功的 process 建 event（`AMDSetHookE_<pid>`）。照檔名算：別的資料夾的 `machopo.exe` 拿不到，改了檔名的複本和硬連結拿得到。同一張 GPU 的 D3D11（14 個）、Vulkan（20 個）和 WARP 的 D3D12（14 個）沒有。**在 sandbox 裡沒有這個上限**（7d2）：同時開 14 個都用 GPU，`--no-sandbox` 時第 11 個起是 WARP。每個 AppContainer 看到的具名物件是自己的一份【推論】。
- **一個 composition surface 的 handle 上同時只能有一個 swap chain**（原型），GPU process 死了也不會放掉：重開的沿用原本的 handle 時建 swap chain 失敗（`0x887A0036`）、machopo 結束。每個 GPU process 給新的一對。
- **`browser` 的整合測試的執行檔起不了 renderer**（7a）：它連進了 wgpu，啟動時就載入 `user32`、`gdi32`、`opengl32`，在關掉 win32k 的 sandbox 裡以 `0xC0000142` 結束。`crates/browser/build.rs` 照 `machopo` 執行檔的清單 `/DELAYLOAD` 這些 DLL。
- **debug build 的 shader 在 AppContainer 裡編不出來**（7d2）：shader 帶除錯資訊時，系統的 shader 編譯器（FXC）要用系統的加密元件替它編號，在那裡用不了，建 device 就失敗。兩種模式都拿掉 wgpu 的 `InstanceFlags::DEBUG`；release 本來就沒有。
- 建 device 時 wgpu 自己編幾個 compute shader，所以驅動的 shader 編譯器和 `dxilconv.dll` 在降權之前就載入了。sandbox 裡讀不到 D3D 的 shader 快取。
- **環境**（7d2，用一個小的 debugger 看每個 DLL 問了哪些）：wgpu 只有 `WGPU_DX12_PRESENTATION_SYSTEM`；AMD 的驅動只有 `SteamAppId`、`upc_product_id` 和它內建的 mimalloc 的選項；D3D 的都是測試用的名字；快取的目錄從使用者的 profile 拿。一次複製整份環境的 C runtime 之後讀哪一個看不出來。只給清單之後，和給全部時一樣用得了 GPU。
- **DXGI 在驅動載入不了時照樣列得出那張 GPU**（7e）：先載入 DXGI 和 D3D12 自己的 DLL、降權再列，列出 RX 7900 XTX，wgpu 一個 adapter 都沒有。「有 GPU 卻用不了」靠它認。整條手動確認過（暫時改程式讓 GPU process 看不到 GPU）：預設的記一行 error 說是哪張 GPU 和兩個開關、退回 thread、用 GPU 畫；`--gpu-process` 的記 warning、用 WARP 畫；加 `--no-sandbox` 的不說 sandbox。
- 開關 80 個視窗（visual 和 handle 各 40 個）之後，`dwm.exe` 的 private bytes、handle 和 GPU 記憶體都沒變（7c1）。
- 換 GPU process 時網頁白約 10 ms，sandbox 裡外都有，沒有改。結束 GPU process 連跑時有一次視窗的位置變成別的顏色（`#ebebeb`，machopo 沒有用），多半是別的視窗蓋住了【推論，沒有截圖】。

#### 工具和開發機

- **`target/debug/deps` 太大時每個 GPU 的測試都很慢**（5b、5c，macOS）：wgpu 的 `enumerate_adapters` 單獨 3.5 秒、同時 5 個 GPU process 時 12.8 秒，Browser 的 process 裡第一次建 Viz 要將近 50 秒，GPU process 在建 device 時就被 2 秒的 watchdog 結束。同一個 binary 複製到空的目錄跑就好了（0.94 秒）。那時約 60 萬個檔案；`cargo clean` 刪了 920,887 個檔案、294.8 GiB。因此測試 binary 自己起的 GPU process 不開 watchdog，端到端的卡住在 `shell` 測。哪個系統元件讀它沒有查。
- **和別的 worktree 共用 `target/` 時編到別人的 crate**（2a、5c）：path 的 crate 的 fingerprint 看修改時間，回來之後要 `touch` 原始碼重編。比對舊的 commit 用自己的 target 目錄。
- `cargo update -p sunaba` 會把別的 crate 依賴的 `windows-sys` 換到別的版本（4a、6e2、7d1），所以 `Cargo.lock` 只改 `sunaba` 那幾行，用 `cargo metadata --locked` 確認。
- `bench.py raster` 的第三張表從 Viz 拆成兩條 thread 之後一直是 0（5d），`raster_test` 因此失敗，它不在 CI 上所以沒人發現。改讀 `CrGpuMain`，加上 GPU process 的 IO thread。報告最後一欄「To the screen」只量到 Viz 把 frame 交給 `CrGpuMain`，工具沒改，`docs/benchmarks.md` 寫明了。同一個工具在 Linux 的真視窗上沒給 `--gpu-process`，第一次量的其實是 thread（6f），修了重量。
- GPU process 經過直連通道送的訊息原本沒有 trace 的 `Send` 和 `Receive`（5d），補了；經過 Browser 的不加，會數兩次。
- 壓力測試的 `render-passes` 在 process 模式下非預期地通過：1,100 個 shared image 是 GPU process 的，不算 Browser 的。拿掉 macOS（5d）和 Windows（7a）的預期失敗。
- `renderer_sandbox_windows` 找 renderer 的方法是「Browser 的 child 裡降到 Untrusted 的」，GPU process 也降了之後會找錯，改成問 Browser（7d2）。
- 第 42 條原本寫錯了（5b 重讀 Chromium 的 `gpu_watchdog_thread.cc`）：Chromium 的 watchdog 只看 GPU main thread，compositor thread 由只記錄的 `base::HangWatcher` 看。使用者確認 machopo 兩條都看。

#### 看到、和這份無關、沒有改的

- 壓力測試的 `canvases-past-the-regions-every-frame` 在 macOS 的 thread 模式下 Browser 長了 139 到 384 MiB（預期 64 MiB 以內），這份 RFC 之前的 commit（`7398dde5`）也是；是哪一個改動造成的沒有找。process 模式下照預期。
- WPT 的 `the-iframe-element` 有 17 到 19 項非預期（sandbox 的彈出視窗和下載的非預期通過，加上 `iframe_sandbox_navigation_download_allow_downloads.sub.tentative` 的 `<object>` 逾時和一個時有時無的逾時），三個平台、兩種模式都一樣：它們的 `.ini` 是彈出視窗和下載做出來之前寫的。
- Windows 上 `scripts/boundary/boundary_test.py` 的 `test_memory_now_is_not_the_peak` 每次失敗（量的是 private 的 commit，Python 的匿名 `mmap` 不算在裡面），`scripts/fuzz_runner_test.py` 和 `scripts/metrics_test.py` 也有失敗（檔名的冒號、直接執行 shell script）。
- Windows 上整套 `shell` 的整合測試每次有 2 行 renderer 的「shutdown gave up」，thread 模式和改之前也有，沒有查是哪兩個測試（7a）。

### 不穩定的測試

查到原因、修了的：

- **Windows 上整套 `shell` 的整合測試每次有幾個失敗**（7a 到 7c2）：AMD 的驅動讓超過 10 個的 machopo 都在 WARP 上畫，把 CPU 佔滿，別的測試跟著超過時間，GPU process 也超過 2 秒才結束。sandbox 裡沒有這個上限：7d2 之後照預設同時跑 32 個，三次全過，每次約 23 秒（之前約 50 秒）。那時失敗過的有 `automation_pipe::discovery_tells_of_the_tabs`、`automation_pipe::the_machopo_domain_uses_the_window`、`automation_pipe::a_gpu_process_that_hung_is_ended_by_its_watchdog_and_another_draws`、`images::animated_image_repaints_idle_page_without_dom_mutations`、`images::animated_image_pauses_in_background_tab_and_resumes_on_activate`、`webdriver::a_session_with_a_hung_page_ends_in_time`、`unwanted_loads::an_img_given_another_src_and_a_link_taken_out_cancel_theirs`，試過單獨跑的都過。前兩個在 thread 模式下也有：`discovery_tells_of_the_tabs`（之前的 RFC 也記過）是 `about:crash` 的 renderer 200 ms 內沒結束就被 kill、說成 `killed`，多半是在等 WER【推論】，那段沒有改；`the_machopo_domain_uses_the_window` 的兩張截圖為什麼不一樣沒有找到。
- **`automation_pipe::a_gpu_process_ends_as_machopo_does_whatever_viz_is_doing`**（7c1，Windows）：同樣的原因，七次失敗 3 次；機器閒著時 GPU process 0.09 秒就結束，24 個 machopo 同時開關時最大 1.30 秒。改成看 GPU process 的結束碼是它自己的 0，不看它 2 秒內在不在。
- **`hot_paths::ten_frames` 和 `hot_paths::a_canvas_drawn_ten_frames` 的 `SharedImagePixelsReturned` 數到 9 則**（CI 在 5d 和 7e 各一次）：像素還回來的那一則在 GPU 忙時會晚於最後一個畫面，測試把它數到 GPU 排空為止，但只認經過 Browser 的名字（`CompositorMsg::`），不認直連通道的（`CompositorFrameSinkClientMsg::`）。讓 `CrGpuMain` 多等 40 ms 重現得出，兩種名字都認之後三次都過。Windows 上整套跑時 `ten_frames` 也少過一次這一則（7c1）。
- **`webdriver::frames_of_another_site_are_worked_in`**（`element not interactable`，這份 RFC 之前就有，2a 到 5c 一直碰到）：子 frame 載入之後馬上點，那時它的 viewport 還是 0×0，大小要等父 frame 經過 Browser 傳來。改成先等子 frame 的 `innerWidth`、`innerHeight`（5c），之後 12 輪都過。
- **`site_per_process::a_renderer_process_tells_viz_the_epoch_it_acknowledged`**（5b）：退休的 sink 不只一個、各有自己的 epoch，測試等到較早的就往下走；中間那個 process 的 `ChannelGone` 也可能晚到。改成等對的 epoch 和那一則。
- **`site_per_process::two_same_site_iframes_share_process_in_process`**（5b，這份 RFC 之前就有）：Viz 在自己的 thread 上收到登記，比 frame 進到 frame tree 晚。改成先等三個 sink 都記下來。
- `raster_test.py` 的 `test_a_page_scrolled_and_resized` 偶爾是 3 條 thread 不是 2 條（5d）：一次只有一個 tile 的更新由 compositor thread 自己 raster。預期改成 2 或 3。
- `html` 的 `xml::billion_laughs_and_circular_entities_fail_fast`（6f、7e、CI）：要 2 秒內做完，debug build 在 Linux 上單獨跑 1.7 秒，在 Windows 上 5 到 7 秒。`main` 的 `a124dcfd` 改掉了它慢的原因。
- **`content_security_policy::upgrade_insecure_requests_end_to_end_headers_reporting_navigations_set_oopif_sandbox_and_meta`**（merge 之後，macOS，整套跑時失敗一次；和 GPU process 無關）：圖片的違規在它的請求送出之前就回報，測試等到三則回報和兩個 iframe 就去查伺服器，那時圖片的請求可能還沒到。讓那個請求晚 500 ms 送出，三次都重現；改成頁面連圖片的 `load` 一起等，同樣的延遲下通過，讓每個請求都帶 `Upgrade-Insecure-Requests` 時照樣失敗。

沒有修的：

- `blob_registry::indexed_db_blobs_persist_across_reopen_self_copy_delete_and_keypaths`（`open profile 2: InUse`；macOS，5c 時整套跑 6 次失敗 2 次）：單獨跑過，已經記在 `docs/test-gaps.md`，原因沒查。
- `ipc` 的 `inherited_pipe::children_started_at_once_each_have_their_own_ends_alone`（3b，macOS）：寫給 child 時 `BrokenPipe`，一次；單獨跑 20 次都過，原因沒查，之前的 RFC 也記過。
- `net` 的 `websocket::tests::wss_handshake_uses_additional_trust_anchor_host_mapping_and_sec_fetch_headers`（4b，macOS）：等握手的 5 秒逾時，單獨跑 13 次失敗 1 次。推測是 macOS 的 Security 驗證憑證偶爾慢，沒有查到。
- `web_animations::a_replaced_animation_is_removed`（macOS，5c 的 commit 上一次）：單獨跑過，沒有查。
- `site_per_process::oopif_input_fast_path_click_border_padding_transform_opacity_zero_and_pointer_events_none_multi_process`（7d2，Windows，一次）：測試在瀏覽器收掉之後才等 click 送出的 `fetch`，那個請求還沒送出去時就永遠等不到（讀程式看出來的，沒有重現）。它的 Viz 是 thread。
- reftest `css/css-transforms/3dtransform-and-position-sticky-002.html`（7a，Windows，一次）：差 128 個 pixel、每個 channel 最多差 1，單獨跑都過。那一批有 44 個 machopo 在 WARP 上畫，參考圖和測試多半是不同的 adapter 畫的【推論】；7e 全部用 GPU 畫時過。

### 量測

thread 模式是 `--in-process-gpu`，process 模式是 `--gpu-process`。`bench.py` 的兩個 canvas 的 case 和 `raster --window` 的表在 `rfcs/0012-speedometer/progress.md` 的「量測的紀錄」（macOS 2026-12-21，Linux 和 Windows 2026-12-22）。原型的程式和重跑的方法在 git 的歷史裡（這個資料夾的 `prototype/`）。

#### 兩種模式的整輪

macOS（2c；壓力測試是 `ci`；兩種模式接著跑，跑三輪，先編好；秒）。決定不加同時啟動幾個 GPU process 的上限（第 21 條）：

| 跑什麼 | thread 模式 | process 模式 | 結果 |
| --- | --- | --- | --- |
| `scenarios` | 27、26、26 | 24、24、24 | 兩種都是 153 次、0 失敗 |
| `reftest` | 10、9、9 | 8、8、7 | 兩種都是 168 個、都和預期一樣 |
| `wpt`（四個目錄） | 69、69、69 | 69、69、68 | 1,047 個測試、7,389 項；非預期 thread 19、17、17 項，process 17、17、17 項 |
| `boundary`（84 個） | 494、492、494 | 492、495、492 | 各 1 個非預期（上面「找到的問題」的 `canvases-past-the-regions-every-frame` 和 `render-passes`） |

Linux，CI 的條件（6a；`MACHOPO_GPU_ADAPTER=cpu` 是 llvmpipe，`taskset -c 0-3` 給 4 個 CPU，兩種輪流各三次）：情境 thread 42.7、40.5、40.1 秒，GPU process 48.2、48.6、48.3 秒（多 19%）；reftest 13.5、13.5、13.5 對 14.0、14.0、14.0 秒（多 3%）。沒有失敗，第 21 條不變。情境比較慢是測試的跑法造成的：

- 一個情境起、收一個 GPU process，thread 模式下 162 個情境共用一個 process、驅動只載入一次。RADV、不限 CPU 時每個情境的啟動（中位數）從 2 ms 變 38 ms，結束從 14 到 15 ms 變 23 ms，整輪 28.9 對 34.2 秒。
- llvmpipe 的 rasterizer thread 是一個 process 一份：thread 模式整個測試 process 只有 4 條，process 模式 163 個 process、641 條。同樣的時間裡 process 模式畫了 5,511 個 frame、thread 模式 4,558 個，是 thread 模式掉的 frame 比較多。

`shell` 的整合測試大多改用 GPU process 之後（5d，macOS，各三次）：29.07、29.09、29.17 秒，之前 29.11、28.88、28.85 秒。

#### macOS 的交畫面的原型

2026-12-20，`ci` 的 build，60 Hz 的螢幕。GPU process 建 `CAContext` 34 到 39 ms（每次啟動一次，在第一個 frame 之前）；Browser 建 `CALayerHost`、掛上 95 到 146 µs。改大小是原型的 `drive_resize.py`：800×600 分 40 步拉到 1400×1000 再縮回來，每步隔 16 ms，3 輪、243 個大小，兩種模式各跑 3 次。動畫是原型的 `anim.html` 跑 20 秒，各 2 次。

| | thread 模式 | process 模式 |
| --- | --- | --- |
| VSync 的 tick 到 Viz，螢幕亮著（µs，每 60 個一組） | p50 12 到 25、p99 23 到 65；最大 117，啟動時有一次 1,413 | p50 42 到 97、p99 56 到 142、最大 331 |
| 同上，螢幕關著（每秒 10 次的心跳） | p50 19 到 21、p99 32 到 40、最大 43 | p50 64 到 73、p99 98 到 113、最大 140 |
| 改大小：到 presenter 收到新的大小，p50（ms） | 2.9、2.4、8.5 | 3.3、9.6、10.1 |
| 改大小：到那個大小的 frame present，p50（ms） | 13.5、13.0、24.4 | 19.5、25.3、26.1 |
| 同上，p90 | 24.9、28.1、28.8 | 32.3、29.4、30.1 |
| 同上，最大 | 35.3、35.0、35.0 | 40.4、34.8、35.0 |
| 動畫的 CPU（一個核心的 %） | Browser 34.7、30.4；renderer 11.2、10.8；共 45.9、41.2 | Browser 2.3、2.3；GPU process 31.3、31.4；renderer 10.4、10.4；共 44.0、44.1 |
| 動畫的 present 的間隔（每 120 個一組） | p50 16.64 到 16.67 ms、最大 18.3 ms | p50 16.65 到 16.68 ms、最大 18.3 ms |

每個大小都畫出了那個大小的 frame；沒有用 fence。沒量的：present 到上螢幕多久（要錄螢幕）、120 Hz 的螢幕、視窗搬到 scale 不同的螢幕。

#### macOS 的視窗做完之後

3b，同樣的 `ci` build、同樣的腳本；改大小兩種模式輪流各 3 次，動畫輪流各 4 次（第 1、2、5、6 次；第 3、4 次螢幕鎖了、沒有畫，不算）：

| | thread 模式 | process 模式 |
| --- | --- | --- |
| 改大小：到 presenter 收到新的大小，p50（ms） | 8.6、9.5、9.4 | 8.4、9.2、10.3 |
| 改大小：到那個大小的 frame present，p50（ms） | 24.5、25.3、25.2 | 24.2、25.0、26.1 |
| 同上，p90 | 29.0、29.4、29.3 | 28.8、29.2、34.0 |
| 同上，最大 | 37.9、35.1、37.3 | 35.0、37.9、47.1 |
| VSync 的一拍到 Viz，改大小時（µs） | p50 24 到 31、p99 29 到 54、最大 99 | p50 41 到 69、p99 52 到 87、最大 121 |
| 同上，動畫時 | p50 20 到 25、p99 28 到 44、最大 213 | p50 43 到 57、p99 65 到 150、最大 3,227（一次） |
| 動畫的 CPU（一個核心的 %，第 5、6 次） | Browser 23.1、23.1；renderer 7.5、7.5；共 30.6、30.6 | Browser 1.6、1.6；GPU process 21.2、21.1；renderer 7.2、7.1；共 30.1、29.8 |
| 整台機器的 GPU 的用量（4 次的平均） | 18.8%、19.6%、19.8%、19.7% | 18.9%、18.7%、19.1%、19.2% |
| present 的間隔超過 25 ms 的 | 1 個（30.3 ms） | 2 個（90.2、29.1 ms，都在同一次，原因沒查） |

flush 要多久（3a，1600×1200、scale 2，3 次）：沒有改動時 p50 0.13 µs；present 之後、layer 沒改 1.1 到 1.2 µs；換了大小的 frame 18.8 到 19.0 µs、最大 31 到 32 µs。present 之後即使 layer 沒改也有東西要送，所以那一次 flush 留著。`bench.py raster` 看到 Viz 畫一個 frame 每次多 0.1 到 1.5 ms，也是它。

#### Wayland 的交畫面的原型

2026-12-21，`dev` 的 build（開了最佳化）、RADV、VSync 由 Browser 轉送。(a) 在 CPU 上等那次 submit 做完，(b) 把 sync_file 掛到 dmabuf 上；選 (b)（第 66 條）。`anim.html` 跑 20 秒，每種 3 次，每秒都是 59.9 或 60.0 個 frame：

| | thread 模式 | process 模式 (a) | process 模式 (b) |
| --- | --- | --- | --- |
| 畫好到視窗的 surface commit，p50（ms） | 0.116、0.119、0.117 | 1.091、1.129、1.067 | 0.104、0.106、0.149 |
| 同上，p99 | 0.347、0.363、0.355 | 2.215、2.321、2.097 | 0.271、0.273、0.389 |
| 同上，最大 | 0.461、0.588、0.564 | 3.331、3.381、2.951 | 0.437、0.342、0.523 |
| `CrGpuMain` 每個 frame 等的（平均，µs） | — | 978、1,052、980 | 8、8、11 |
| CPU（一個核心的 %）：Browser | 8.9、9.0、9.0 | 1.8、1.7、1.7 | 1.6、1.6、1.8 |
| CPU：GPU process | — | 6.5、6.4、6.4 | 6.4、6.5、7.4 |
| CPU：renderer | 7.7、7.7、7.9 | 7.3、7.2、7.1 | 7.0、7.1、7.5 |
| CPU：共 | 16.6、16.7、16.9 | 15.7、15.3、15.3 | 15.0、15.2、16.7 |

GPU process 自己用 60 Hz 的計時器和 Browser 轉送的差（共 11.9、17.4、14.9 對 17.0、17.2）在同一種跑法前後的差之內。

改大小（同一個 `drive_resize.py`，(a)，輪流各 3 次；100 ms 內畫出那個大小的才算）：

| | thread 模式 | process 模式 |
| --- | --- | --- |
| 100 ms 內畫出那個大小的 | 70/243、69/243、72/242 | 240/242、239/242、240/242 |
| 從視窗的新大小到那個大小的 frame commit，p50（ms） | 15.8、14.3、15.6 | 11.1、11.6、11.8 |
| 同上，p90 | 20.9、21.9、22.2 | 18.1、17.8、17.9 |
| 同上，最大 | 54.6、44.4、85.1 | 23.3、22.7、21.4 |
| 改大小時每秒畫幾個 frame（每輪） | 31、33、24；30、36、29；27、30、28 | 61、63、63；62、62、60；63、62、60 |

thread 模式少一半以上的 frame 是本來就有的，原因沒有量【推論：每換一個大小 Mesa 的 WSI 重建 swapchain】。

- **buffer**（11 次）：從 `Present` 到回到 GPU process 平均 31.7 到 32.9 ms、最多 52 ms；建了第 3 個 buffer 的只有 1 次，跳過的 frame 0 個。
- **GPU process 當掉**：Browser 5 ms 知道、9 ms 開了新的，畫面停在舊的 frame 76 ms。
- **llvmpipe**：對齊之後每 5 秒 297 到 301 個 frame，(a) 每個 frame 等 17 到 18 µs，buffer 平均 28 ms 放回來。
- 沒量的：120 Hz 的螢幕、scale 不同的螢幕、NVIDIA 和 Intel 的驅動、有沒有 tearing（要錄螢幕）。

#### Windows 的交畫面的原型

2026-12-22，`target/debug`（`dev` profile）、`anim.html`、視窗 1600×1000，幾種輪流開。B 是 Browser 留著 DirectComposition 的樹、交 handle，A 是 GPU process 自己的子視窗；選 B（第 89 條）。先只比 B 的 VSync（各 3 次、每次 12 秒；換顏色各 180 次）：

| | thread | B，Browser 轉送 | B，自己建 VSync |
| --- | --- | --- | --- |
| CPU（一個核心的 %）：Browser、GPU process、renderer | 35.1、沒有、12.3（共 47.5） | 2.7、34.9、13.3（共 50.9） | 2.0、35.8、14.3（共 52.2） |
| 叫網頁換顏色到螢幕上變色，動畫在跑：p50、p90 | 26.8、31.7 ms | 25.3、28.3 ms | 25.2、28.5 ms |
| VSync 的 tick 到 Viz，p50 | 22 到 29 µs | 29 到 58 µs | 23 到 31 µs |
| 改大小：視窗變成那個大小到 present 它，p50、p90、p99 | 14.2、23.0、34.5 ms | 15.2、23.5、35.1 ms | 14.8、23.8、36.2 ms |
| 螢幕上內容的右緣落後視窗：p50、p90、最大 | 0、22、68 px | 0、22、68 px | 0、22、68 px |

A 和 B，同一個執行檔、VSync 都轉送、和 thread 模式一起重量一次：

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

B 換上新的 surface 的時機：畫好第一個 frame 才換時舊畫面留 547 到 576 ms（4 次有 2 次網頁白約 10 ms），立刻換時黑 409、422 ms。**WARP**（各 2 次）：三種都用掉約 10 到 12 個核心，靜止時換顏色 p50 是 276、275、227 ms，動畫在跑時每種都有超過 1 秒的。

#### Windows 的視窗做完之後

thread 模式從 visual 換成 handle（7c1，`target/debug`，兩個執行檔輪流開）分不出差別：CPU 共 46.6 對 46.5；動畫在跑時換顏色 p50 30.2 對 28.3 ms、靜止 17.5 對 18.8 ms；內容落後視窗最大 67 對 45 px。`about:gpulost` 從什麼都沒有約 92、96 ms 變成舊畫面留約 150、136 ms。

GPU process 和 thread 模式（7c2，`target/debug`，還沒有 sandbox，同一個執行檔輪流開）：

| | thread | GPU process |
| --- | --- | --- |
| CPU（一個核心的 %，4 次、每次 12 秒）：Browser、GPU process、renderer | 35.2、沒有、12.1（共 47.3） | 2.8、33.9、13.2（共 49.9） |
| 叫網頁換顏色到螢幕上變色，動畫在跑（240 次）：p50、p90、p99 | 29.7、33.6、34.6 ms | 27.8、33.3、34.5 ms |
| 同上，網頁靜止 | 18.5、23.0、29.7 ms | 19.7、23.3、30.4 ms |
| 改大小時螢幕上內容的右緣落後視窗（約 1,800 次）：p50、p90、p99、最大 | 0、22、23、45 px | 0、22、45、68 px |
| `about:gpulost`（各 2 次） | 舊畫面留約 150、137 ms，網頁空白約 10 ms | 舊畫面留約 137、163 ms |
| 結束 GPU process（3 次） | — | 舊畫面留約 668、671、663 ms，3 次有 2 次網頁白約 9 ms |
| private 記憶體（各 1 次）：Browser、GPU process、renderer | 1,177、沒有、42 MB | 45、1,142、43 MB |

#### Windows 的 sandbox

7d2，release，RX 7900 XTX，144 Hz，三種輪流跑：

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

- sandbox 裡少的約 300 ms 和約 700 MB 都在建 device 那一段，是驅動在外面多做了什麼，沒有查；CPU 和延遲分不出差別。
- 沒有 shader 快取的代價是第一次用到每個 shader 時多花的那 33 ms，每個 GPU process 一次。

#### 啟動、macOS 和 Linux 的 sandbox、其他

啟動到 Viz 畫出第一個 frame（從啟動到 `Machopo.captureWindow` 回答，兩種輪流各 10 次的中位數）：

| 平台和 build | GPU process | thread |
| --- | --- | --- |
| macOS，`perf`、headless（5d） | 96 ms（96 到 98，第一次之外） | 95 ms（95 到 99） |
| Linux，debug、headless，RADV（6a） | 66 ms | 62 ms |
| Linux，debug、headless，llvmpipe、4 個 CPU（6a） | 84 ms | 78 ms |
| Linux，`perf`、headless（6f） | 66 ms | 57 ms |
| Linux，`perf`、Wayland 的視窗（6f） | 121 ms（Browser 建 instance 時 160 ms） | 131 ms |
| Windows，`perf`、headless（7e） | 245 ms | 526 ms |
| Windows，`perf`、視窗（7e） | 505 ms | 731 ms |

- Linux 上 Browser 不建 wgpu 的 instance 之後，它的 RSS 從約 201 MB 變約 131 MB。
- **macOS 的 Metal 的 shader 快取**（第 35 條，debug build，`gpu_process::viz_in_a_gpu_process_draws_a_clients_frames` 整個測試）：擋掉時 2.55 到 2.59 秒，不擋 2.42 到 2.44 秒，每次 GPU process 啟動多約 150 ms。
- **Linux 的 sandbox**（debug、headless，啟動到第一張截圖，各 10 次的中位數）：RADV 上裡面 97 ms、外面 96 ms、外面關掉 Mesa 的快取 97 ms；lavapipe 上 126、109、142 ms。
- **GPU process 當掉到新的起來**（macOS，5a，一次）：到新的拿到通道約 13 ms，再 22 ms 找到 adapter。
- **往 Viz 的路的讀鎖**（第 43 條，macOS，release，`std::sync::RwLock` 5,000 萬次、三輪）：沒有人搶時約 4.3 ns，另一條 thread 不停地拿時約 40 ns。送的人每秒最多幾百則，幾乎不搶。

### 人看的

| 日期 | 平台 | 看了什麼 |
| --- | --- | --- |
| 2026-12-20 | macOS | 原型 A 的視窗：瀏覽器的 UI、網頁、方向、Retina 的 scale、顏色對；拖右下角改大小，兩種模式看不出差別 |
| 2026-12-20 | macOS | 3a：`machopo --gpu-process` 的視窗貼齊左上角、不糊；看到改大小時內容上下抖（上面「找到的問題」的 gravity），改了之後再拖不抖；換深淺色時露出的底色跟著換。覺得 process 模式比 thread 模式「陡」，各錄一段量：內容落後的格數 p50 2.1 對 2.2、p90 3.3 對 4.0，差不多 |
| 2026-12-20 | macOS | 3b：`about:demo` 和原型的 `anim.html`，畫面、改大小、捲動和動畫、換深淺色都沒有問題 |
| 2026-12-21 | macOS | 4b：GPU process 在 sandbox 裡的視窗，畫面、改大小、動畫和沒有 sandbox 時一樣，log 沒有 sandbox 的錯誤 |
| 2026-12-21 | Linux | 6d：拖拉視窗邊緣改大小沒有問題，和 `--in-process-gpu` 看起來一樣。另外用 screenshot portal 截整個螢幕在本機看：位置和 scale 對，lavapipe 的也對 |
| 2026-12-22 | Linux | 6f：打三次 `about:gpucrash` 退回之後的 `about:demo`，拖拉視窗邊緣改大小沒有問題。另外截圖看退回之前、之後、改成 700×500 和 1200×900 之後的畫面，沒有被裁在原本的大小 |
| 2026-12-22 | Windows | 7c2：`machopo --gpu-process` 的 `about:demo`，用滑鼠拖視窗的角放大縮小，順，沒有問題 |

### 跑過的

每個平台最後一次整套的。`sanity.py` 八項是 deps、spans、boundary、tla、unsafe、tests、numerics、docs。

**macOS**（第 5 階段做完，5d，2026-12-21）：

- `cargo test --workspace --no-fail-fast`：71 組、8,771 個通過、2 個 ignored；`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py`（沒有跑 tla）、`protocol_overview.py --check`、五個量測工具的測試、`scripts/viz_mode_test.py`、`wpt_expectations_test.py` 都過。
- 情境：GPU process 157 次、`--in-process-gpu` 157 次、`--window` 118 次，都過；`reftest` 都過；`boundary`（`ci`）84 個都照預期。
- WPT 的 `uievents`、`html/semantics/embedded-content/the-iframe-element`：19 個不照預期，用 `--in-process-gpu` 重跑一模一樣。
- `browser fuzz`：最後一次 5 分鐘的在 3b（`renderer_message` 166,505 次、`compromised_renderer` 85,552 次、`gpu_message` 349,071 次、`renderer_to_gpu` 435,262 次），改了重開之後在 5a 又跑 3 分鐘，都沒有找到東西。
- `sunaba` 0.1.2 在它的 CI 上三個平台都過。

**Linux**（第 6 階段做完，6f，2026-12-22）：

- `cargo test --workspace --no-fail-fast`：只有 `xml::billion_laughs_and_circular_entities_fail_fast` 失敗；第 82 條改了之後 `cargo test -p shell -p viz_platform` 再跑都過（`shell` 136 + 18 + 1,155 個，`viz_platform` 54 個）。`cargo fmt --check`、clippy、`sanity.py` 八項、`scripts/viz_mode_test.py`、`raster_test.py` 都過。
- 真視窗的情境：GPU process 和 `--in-process-gpu` 各 123 個都過，`pipe --window`、`platform --window` 也過。
- 沒有平台視窗的情境：6e2 在 RADV 和 lavapipe 上各 162 個都過；兩種模式的在 6a，各 162 個都過。
- 6a 跑的：`reftest` 168 個、WPT 四個目錄 7,389 個檢查，兩種模式結果一樣（WPT 各 17 個不照預期）；`boundary`（`ci`）84 個都照預期，`--explore 20` 都過。
- `browser fuzz`（6e2，四個各 5 分鐘）和 `ipc fuzz`（6c，四個各 5 分鐘：`endpoint` 1,774,665 次、`frame` 17,493,528 次、`pipe` 578,711 次、`region` 812,427 次）都沒有失敗。`ipc miri`：核心和 `data_pipe` 的 77 個通過；端點的 77 個跑了 55 個、都通過，之後停掉。
- `sunaba` 0.1.3 在它的 CI 上三個平台都過。

**Windows**（第 7 階段做完，7e，2026-12-22）：

- `cargo test --workspace --no-fail-fast`：只有 `xml::billion_laughs_and_circular_entities_fail_fast` 失敗。`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 八項、`protocol_overview.py --check`、`scripts/viz_mode_test.py`、五個量測工具的測試都過。
- 真視窗的情境：GPU process 和 `--in-process-gpu` 各 123 個都過，加上 pipe 的和 `pixels` 四種。
- 預設的模式（在 sandbox 裡）：`reftest` 168 個都照預期，全部用 RX 7900 XTX 畫（7a 約 20 個退到 WARP）；WPT 的 `uievents`、`pointerevents`、`the-iframe-element` 和 `3dtransform-and-position-sticky-002.html` 有 19 項非預期，都是 `the-iframe-element` 的那一批；`boundary`（`ci`）84 個都照預期，`--explore 20` 都過。
- 7a 跑的：沒有平台視窗的情境 162 個、`reftest` 168 個、WPT 四個目錄，兩種模式各一次。
- `browser fuzz`（ASan）：7a 四個各 10 分鐘（`renderer_message` 37 萬次、`compromised_renderer` 9 萬次、`gpu_message` 72 萬次、`renderer_to_gpu` 25 萬次），7c2 再跑 5 分鐘，沒有 crash、逾時或記憶體超過。
- `sunaba` 0.1.4 在它的 CI 上三個平台都過。

**CI**（Linux，2026-12-22，`7f91be6f`，這個 branch 第一次有 7a 到 7e）：lint（含 clippy）過；`cargo test --workspace` 兩個失敗，其他都過：`xml::billion_laughs_and_circular_entities_fail_fast` 和 `hot_paths::a_canvas_drawn_ten_frames`，原因和修法在上面「不穩定的測試」。

**merge 之前**（Windows，2026-12-22，rebase 到 `main` 的 `cf5959bc`、改好 `hot_paths` 之後）：

- `cargo test --workspace --no-fail-fast`：71 組、8,961 個通過、3 個 ignored，沒有失敗。`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 八項、`protocol_overview.py --check`、`scripts/viz_mode_test.py` 都過。
- 真視窗的情境（GPU process）：123 個都過，加上 pipe 的和 `pixels` 四種。
- macOS 和 Linux 沒有再跑。

**merge 之後**（macOS，2026-12-22，`main` 的 `7e170a9b`，第 6、7 階段的改動第一次在 macOS 上編和跑）：

- `cargo test --workspace --no-fail-fast`：71 組、8,978 個通過、2 個 ignored，一個失敗（上面「不穩定的測試」的 `content_security_policy` 那個，改了之後 `browser` 的 478 個連跑四輪都過）。`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`sanity.py` 八項、`protocol_overview.py --check` 都過。
- 沒有平台視窗的情境 162 次、`reftest` 168 個都過。
- 真視窗的情境（GPU process）：123 個裡 121 個過，包括 `gpu-fallback`。`caret-editing-host` 和 `caret-inactive` 連著失敗，都要視窗有焦點，單獨各重跑三次都過；像是那時視窗沒有焦點，但 log 沒有記，沒有證實。

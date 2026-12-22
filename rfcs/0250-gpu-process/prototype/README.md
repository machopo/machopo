# RFC 0250 的原型（不合併）

三個原型：第 3 階段的 macOS（下面的第一節）、第 6 階段的 Linux 的 Wayland（第二節）和第 7 階段的 Windows（第三節）。這份 RFC 做完、結論都在文件裡之後整個資料夾可以刪掉。

## 第 3 階段的原型 A：macOS

回答 `../details.md` 的「macOS 的交畫面」裡 A 的問題（`../README.md` 的已決定的事項第 22、23 條）：GPU process 把 wgpu 的 `CAMetalLayer` 放進私有的 `CAContext`，Browser 用 `CALayerHost` 掛上；VSync 留在 Browser，每個 tick 送給 GPU process（第 24 條）。結論在 `../details.md` 的「macOS 的交畫面」，量到的數字在 `../progress.md` 的做過的檢查裡第 3 階段的原型那一段。

- `prototype.patch`：對 `0250` 的 `8f361b8d`（2026-12-20）的 patch。在乾淨的工作目錄 `git apply rfcs/0250-gpu-process/prototype/prototype.patch` 套上，`git apply -R` 拿掉。套上之後 macOS 上 `machopo --gpu-process` 開得了視窗。
  - `protocol`：`GpuOutput::Window`（視窗的大小和 scale）；`DisplayMsg::ForwardedVSync`（Browser 的 tick）；`VizHostMsg::CaContext`（context 的號碼）、`VizHostMsg::VSyncActive`（Viz 要不要 tick）。
  - `viz_platform::macos::remote`：GPU process 的 presenter（`RemoteLayerPresenter`：建 `CAContext` 和 `CAMetalLayer`，每次改 layer 和 present 之後 `CATransaction::flush()`），和 Browser 那一半（`register_host_view`、`host_ca_context`：建 `CALayerHost`、設號碼）。
  - `viz::viz_main`：`GpuOutput::Window` 時用這個 presenter，VSync 用 Browser 送來的 tick（`ForwardedVSyncSource`）。
  - `shell`：`--gpu-process` 有視窗時不建 presenter、啟動 GPU process 時給視窗的大小，`browser_window::forward_vsync` 的 thread 把 `CADisplayLink` 的 tick 送給 GPU process。
  - 量測用的 log：`PROTOTYPE: µs from the display link's tick to Viz`（`viz::thread`）、`PROTO_RESIZE`（視窗、presenter、present 各自看到新的大小的時間）、`PROTO_PRESENTS`（present 的間隔）。
- 不照規則寫的（重寫時要做的）：沒有測試和 mutation test；`unsafe` 在 `viz_platform`、沒有寫進 soundness 的文件；送出的結果用 `let _ =` 丟掉；沒有 fence；視窗搬到 scale 不同的螢幕時不處理；GPU process 沒有 sandbox。
- `anim.html`：左上一個藍色方塊、視窗右下一個固定的綠色方塊、一個用 `requestAnimationFrame` 移動的紅色方塊。
- `drive_resize.py`：從 automation pipe 開視窗，用 `Browser.setWindowBounds` 一步一步改大小，從 log 算每個大小從視窗到 presenter、到 present 多久。
  `python3 rfcs/0250-gpu-process/prototype/drive_resize.py target/ci/machopo --gpu-process file://$PWD/rfcs/0250-gpu-process/prototype/anim.html <log> 3`
- `anim_cpu.py`：開視窗跑 `anim.html`，量每個 process 用的 CPU 和 present 的間隔。
  `python3 rfcs/0250-gpu-process/prototype/anim_cpu.py target/ci/machopo --gpu-process file://$PWD/rfcs/0250-gpu-process/prototype/anim.html <log> 20`

兩個腳本開的視窗會出現在螢幕上，profile 放在 `<log>` 旁邊。

## 第 6b 段的原型：Linux 的 Wayland

回答 `../details.md` 的「Wayland 的交畫面」列的七題（`../README.md` 的已決定的事項第 59 到 62 條）：GPU process 在 wgpu 的 Vulkan device 上配置 dmabuf、匯出 fd、畫進去，Browser 用 `pidfd_getfd` 拿到 fd、用 `zwp_linux_dmabuf_v1` 做成 `wl_buffer`，attach 到 thread 模式放內容的同一個 subsurface；VSync 留在 Browser，每個 tick 送給 GPU process。答案在 `../details.md` 的「Wayland 的交畫面」最後的「原型的答案」，量到的數字在 `../progress.md` 的做過的檢查裡第 6b 段那一節。

- `wayland.patch`：對 `0250` 的 `3cd310b8`（2026-12-21）的 patch，套法和上面的一樣。套上之後 Wayland 的 session 裡 `machopo --gpu-process` 開得了視窗（只有 Vulkan 的 adapter）。
  - `protocol`：`GpuOutput::Window` 多了 compositor 收的 XRGB8888 的 modifier（`DrmModifiers`，最多 16 個）；GPU process 往 Browser 的 `to_browser::PRESENTATION`（`PresentationMsg`：`Created`（號碼、GPU process 裡的 fd 的號碼、大小、modifier、每個 plane 的 offset 和 stride）、`Present`（號碼）、`Destroyed`（號碼）），Browser 往 GPU process 的 `to_gpu::PRESENTATION`（`PresentationAck::Released`（號碼））。
  - `viz_platform::linux::dmabuf`：GPU process 的 presenter（`DmabufPresenter`）。用 ash 在 wgpu 的 device 上建 `B8G8R8A8_UNORM`、帶 modifier 清單（compositor 收的、驅動能畫也能匯出的、這個大小放得下的）的 image，配置能匯出的記憶體、`vkGetMemoryFdKHR`，`texture_from_raw` 包成 wgpu 的 texture。最多 3 個 buffer。present 時在 wgpu 自己的 command encoder 裡（`as_hal_mut`）記一個把 image 交給 `VK_QUEUE_FAMILY_FOREIGN_EXT` 的 barrier；下次畫進同一個 buffer 之前先記一個拿回來的 barrier，並且等 dmabuf 上的 fence（`DMA_BUF_IOCTL_EXPORT_SYNC_FILE`，compositor 還在讀的話）。`request_device_with_sync_file` 用 wgpu-hal 的 `open_with_callback` 開多了 `VK_KHR_external_semaphore_fd` 的 device。
  - `viz_platform::linux::wayland`：Browser 那一半（`DmabufHost`、`create_wayland_dmabuf_window`）。和 thread 模式共用建 subsurface、viewport、backdrop 的程式；綁 `zwp_linux_dmabuf_v1` 的第 3 版、roundtrip 一次讀 XRGB8888 的 modifier；`Created` 時 `pidfd_open` 加 `pidfd_getfd`、`create_immed`；`Present` 時設 viewport、attach、commit，再 commit 視窗的 surface；`wl_buffer.release` 由 VSync 的 thread 讀到、送回 GPU process。換了 GPU process 時舊的 buffer 換掉了再銷毀。
  - `viz_platform::linux::vsync`：`WaylandVSyncSource::forward_ticks`（frame callback 的 tick 直接送給 GPU process，和 macOS 的一樣）。
  - `viz::viz_main`：Linux 的 `window_renderer` 用 `DmabufPresenter`；GPU process 的 channel 收 `Released`。`viz::gpu_context`：`MACHOPO_PROTO_SYNC_FILE` 時用上面那個開 device。
  - `browser::gpu_host`：`GpuPresentation`（Browser 的 IO thread 收到 `PresentationMsg` 就交給它，帶著 GPU process 的 pid；它往 GPU process 送 `Released`）。
  - `shell`：Linux 上 `--gpu-process` 有視窗時建 `DmabufHost`、不建 presenter；`main` 在有 `WAYLAND_DISPLAY` 時讓視窗用 GPU process。
  - 切換的環境變數：`MACHOPO_PROTO_SYNC_FILE`（sync_file 掛到 dmabuf 上，不等 GPU；沒有時等那次 submit 做完）、`MACHOPO_PROTO_SYNC_NONE`（都不做，對照用）、`MACHOPO_PROTO_GPU_TIMER`（GPU process 自己用 60 Hz 的計時器，不轉送 VSync）、`MACHOPO_PROTO_ALIGN_LINEAR`（只有 LINEAR 時用 explicit 的 modifier，一行對齊 256 bytes）。
  - 量測用的 log：`PROTOTYPE dmabuf presents`（每 5 秒：present 等了多久、等 buffer 回來幾次、等 compositor 讀完多久、送出時 dmabuf 上還有沒有沒好的 fence、buffer 從 present 到放回來多久、幾個 buffer）、`PROTO_RESIZE`（和上面的一樣，`asked` 多記了 Wayland 上 `setWindowBounds` 立刻生效的那條路）、`PROTO_FRAME`（`drawn`：presenter 拿到畫好的 frame；`committed`：視窗的 surface commit 了它）。
- 不照規則寫的（重寫時要做的）：沒有測試和 mutation test；`unsafe` 沒有寫進 soundness 的文件；Browser 不驗 GPU process 送來的數字（號碼、大小、plane、modifier 是不是 compositor 說過的）；`create_immed` 被 compositor 拒絕時整條 Wayland 的連線會斷（見 `../details.md`）；fd 用 `pidfd_getfd` 拿，沒有經過 `ipc`；GPU process 沒有 sandbox；device lost 時舊的 buffer 只銷毀、沒有測過；沒有 fall back 到 thread 模式；換深淺色時 backdrop 不換（Browser 的 `set_background_color` 沒有接到）。
- `anim_cpu_linux.py`：`anim_cpu.py` 在 Linux 上的版本：CPU 從 `/proc` 讀（`ps` 只到秒），另外從 `PROTO_FRAME` 算 frame 從 Viz 到視窗 commit 多久。
  `python3 rfcs/0250-gpu-process/prototype/anim_cpu_linux.py target/debug/machopo --gpu-process file://$PWD/rfcs/0250-gpu-process/prototype/anim.html <log> 20`
- `drive_resize.py` 照用。

## 第 7b 段的原型：Windows

回答 `../details.md` 的「Windows 的交畫面」的 A 和 B（`../README.md` 的已決定的事項第 83、88、89 條）。B：Browser 留著 DirectComposition 的樹，GPU process 在 Browser 建的 composition surface 的 handle 上建 swap chain。A：GPU process 自己的子視窗，Browser `SetParent`。答案在那一節的「B 的原型的答案」和「A 的原型的答案」，量到的數字在 `../progress.md` 的第 7b 段。

- `windows.patch`：對 `0250` 的 `af6e4d27`（2026-12-22）的 patch，套法和上面的一樣。套上之後 Windows 上 `machopo --gpu-process` 開得了視窗。
  - `protocol`：`GpuOutput::Window` 多了 `surfaces`（Browser 的 pid 和兩個 handle 在那裡的號碼）。
  - `viz_platform::windows::dcomp`：`SurfaceHost`（Browser 那一半：樹、每個 GPU process 一對 handle、`renew` 和 `drawn`）；`WindowsDCompPresenter::on_surfaces`（GPU process 那一半，和 thread 模式同一個 presenter，只有 surface 從哪裡來不一樣）；`take_from_browser`。
  - `viz_platform::windows::child`：A 的子視窗（自己的 thread 和 message pump）、`adopt`（Browser 的 UI thread 上 `SetParent`）。presenter 是同一個，樹建在子視窗上。
  - 第二層：樹多一個 visual 和它的 swap chain，每個 frame 和畫進內容的標記移到同一個位置；B 的位置經過 `VizHostMsg::CaLayerParams` 送到 Browser 的 IO thread 改。
  - `viz::viz_main`：Windows 的 `window_renderer`；第一個 frame present 之後借 `VizHostMsg::CaLayerParams` 告訴 Browser。沒有轉送的 VSync 時 GPU process 自己建。
  - `browser::gpu_host`：重開 GPU process 時給一對新的 handle；收到「畫好了」時換上。
  - `viz_platform::windows::vsync`：`forward_ticks`，和 macOS 的一樣。
  - 切換的環境變數：`MACHOPO_PROTO_GPU_VSYNC`（GPU process 自己建 VSync）、`MACHOPO_PROTO_SWITCH_NOW`（重開時立刻換 handle，對照用）、`MACHOPO_PROTO_CHILD`（A；沒有時是 B）、`MACHOPO_PROTO_CHILD_BIG`（A 的子視窗一直比螢幕大）、`MACHOPO_PROTO_LAYER`（第二層）。
  - 量測用的 log（`viz_platform::windows::proto`，兩種模式都有）：`PROTO_PRESENTS`（每 240 個 present：間隔；從 present 到 DWM 顯示它的 vblank 多久，讀 swap chain 的 `GetFrameStatistics`）、`PROTO_TICK`（tick 到 Viz 多久）、`PROTO_RESIZE`（`asked`、`resized`、`presented`）。
- 不照規則寫的（重寫時要做的）：沒有測試和 mutation test；`unsafe` 沒有寫進 soundness 的文件；handle 沒有經過 `ipc`；`SurfaceHost` 是一個 static；Browser 照樣為視窗建 wgpu 的 instance 和一個沒用到的 surface；沒有退回 thread 模式；GPU process 沒有 sandbox。
- `windows.py`：開視窗量，螢幕上實際顯示的用 GDI 抓。環境變數 `MODES` 選模式（預設 `thread,B,A`）。A 要先 `manifest`（每次編完把 manifest 放進 `target/debug/machopo.exe`）。`layer`（第二層）、`edges`（放大時露出來的邊）、`stuck`（暫停 GPU process）、`show`（每種模式截一張）、`measure`（CPU、`PROTO_PRESENTS`、叫網頁換顏色到螢幕上變色多久）、`resize`、`restart`（結束 GPU process 兩次）、`lost`（`about:gpulost` 兩次）。`python3 rfcs/0250-gpu-process/prototype/windows.py measure 3 12 60`；後面加 `MACHOPO_GPU_ADAPTER=cpu` 就是 WARP。

## 第 7d 段的試驗：Windows 的 sandbox

`windows-gpu-sandbox/`：一個小程式，照 `sunaba` 的 policy 啟動自己，試 GPU process 要做的事行不行（2026-12-22；結果在 `details.md` 的「Windows 的 GPU process 的 sandbox」）。不是 machopo，不用先編它，拿到別台機器（NVIDIA、Intel）上也能跑。

- 用 `sunaba` 0.1.4（把第一條 thread 的 token 交給別的 thread：`InitialToken`）；它發版之前用 `[patch.crates-io]` 指到它的 checkout。開始前試的那一次 `sunaba` 還沒有這個，是在它裡面多複製一個 handle 試的，結果一樣。
- `cargo run --release -- ac-signed thread-token gpu` 是 7d 要做的樣子：每一步印 `ok` 或 `FAIL`，最後三行要是 `can't`。`ac-signed late warp` 是 WARP，`none late gpu` 是沒有 sandbox 的對照；其他的在 `main.rs` 最上面。

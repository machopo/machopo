# RFC 0250 第 3 階段的原型 A（不合併）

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

兩個腳本開的視窗會出現在螢幕上，profile 放在 `<log>` 旁邊。這份 RFC 做完、結論都在文件裡之後可以刪掉。

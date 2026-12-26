# RFC 0258：L3 開始前要用原型回答的問題

L3 是把影片自己當一層交給作業系統，Viz 不用每張都和網頁重新合成一次。它主要的好處是省電，但**省多少沒有人量過**。寫 L3 的 RFC 之前，三個平台各做一個小程式，回答兩件事：做不做得到、省多少。原型不合併，放在 `prototype/`。

| 平台 | 做不做得到 | 省多少 | 狀態 |
| --- | --- | --- | --- |
| Windows | 做得到，要多一個 D3D11 的 device | 1 到 3 W，和雜訊差不多（桌機） | 做完，2026-12-26 |
| macOS | 沒有試 | 沒有量 | **要做** |
| Linux（Wayland） | 沒有試；GNOME 上多半只有全螢幕有用 | 沒有量 | **要做** |

這份給在 macOS 和 Linux 上接手的人：先讀「三台都一樣的做法」，再做自己平台的那一節，把結果填回來。

## 三台都一樣的做法

一個獨立的小程式，不動 machopo 的程式。開一個視窗，播假的影片，同樣的內容用幾種方式各畫一次再比。Windows 的在 `prototype/windows/`（`src/bench.rs` 開視窗，`measure.py` 量），內容和量法照它的。

**內容**

- 網頁：一張和視窗一樣大、不會變的圖。
- 影片：6 張做好的 NV12 輪流用，BT.709、limited range，條紋每張都移動。不解碼，所以量到的只有顯示的部分。

**幾種畫法**

| 名稱 | 做什麼 |
| --- | --- |
| `still` | 網頁畫一次，沒有影片。這是底線 |
| `composited` | 每張都把網頁和影片畫進視窗的那一層。現在的 Viz 就是這樣，每次整個視窗重畫 |
| `layer` | 網頁畫一次；影片自己一層，放在網頁上面，每張只換影片那一層的內容，不複製 |

**情況**：視窗 2560 × 1440 裡放 1080p、60 fps；同樣的視窗 30 fps；全螢幕 4K（或螢幕的大小）60 fps。

**一定要做的**（Windows 上踩過的）

1. **送出成功不等於有顯示。** 截圖看影片真的在那裡，並且拿幾個點的顏色和 `composited` 比，差 1 或 2 以內。Windows 的其中一條路每個呼叫都成功，畫面上卻什麼都沒有；另一條少了彩度。
2. **要問系統是誰畫的。** 有自己一層，不代表系統沒有再用顯示卡合成一次；還要合成的話等於沒省。各平台怎麼問寫在下面。
3. 幾種畫法輪流跑，每輪換順序，至少三輪，每次 8 秒以上。平均之外也寫最小和最大。
4. 量之前關掉其他在播影片的程式。筆電拔掉電源線，螢幕的亮度和更新率固定，並寫下來。

**不要做的**：不跑硬體解碼。用不到，而且在顯示卡上解碼的測試要先問使用者。

## macOS

**要回答的**

1. 解好的畫面（IOSurface）直接設成 `CALayer` 的 `contents`，顏色和現在一樣嗎？
2. 視窗裡、全螢幕時各省多少？
3. 這一層能不能掛在 GPU process 現在用的遠端的 `CAContext` 裡？視窗的內容就在那棵樹裡（`crates/viz_platform/src/macos/remote_layer.rs` 的 `RemoteLayerPresenter`）。同一個程式裡建 `CAContext`、用 `CALayerHost` 掛上就夠了。

**已經知道的**

- Chromium 這樣做：`CALayer` 的 `contents` 直接設成 IOSurface。它另外有 `AVSampleBufferDisplayLayer`，只留給全螢幕、背景全黑的時候；註解說其他時候用它「不省電，還多花一點」，而且它不跟著 `CATransaction` 更新，影片會跳（`ui/accelerated_widget_mac/ca_renderer_layer_tree.mm` 的 `DowngradeAVLayersToCALayers` 附近，2026-12-26 讀的）。
- 所以全螢幕時多比一種 `avlayer`：同樣的 IOSurface 包成 `CMSampleBuffer` 交給 `AVSampleBufferDisplayLayer`，背後全黑。
- 1080p 的 CPU 耗電已經因為硬體解碼降到約 20 mW（[RFC 0267](../0267-hardware-decoding-macos/README.md)），那次沒有量 GPU。

**做的時候注意**

- 影片用 `CVPixelBufferCreate` 建 `420v`，要求背後是 IOSurface、Metal 能讀，色彩的 attachment 標 BT.709。
- 每張換不同的 IOSurface；同一塊改了內容再設一次，Core Animation 看不出來有變【照記憶】。
- 改 layer 包在 `CATransaction` 裡，關掉隱式動畫，最後 `flush()`。

**怎麼量**（參數照記憶寫的，先看 `man powermetrics`）

- CPU 和 GPU 的耗電：`sudo powermetrics --samplers cpu_power,gpu_power -i 1000 -n 8`。要輸入密碼，請使用者自己在終端機跑。
- WindowServer 花了多少 GPU 的時間：同一個指令加 `--show-process-gpu`。這是「系統有沒有再合成一次」的線索。
- 整台的耗電：用電池時從 `ioreg -rn AppleSmartBattery` 的電流和電壓算，不用密碼。

**結果**（還沒量）

| 情況 | 畫法 | GPU（mW） | CPU（mW） | WindowServer 的 GPU 時間 | 整台（W） |
| --- | --- | ---: | ---: | ---: | ---: |
| | | | | | |

## Linux（Wayland）

**要回答的**，照這個順序，前面的答案不好就不用做後面的：

1. compositor 會不會把影片那一層直接交給螢幕硬體？視窗裡、全螢幕各是怎樣？
2. 現在的畫法在全螢幕時，是不是已經直接交給螢幕硬體了？是的話 L3 只省 Viz 合成的那一次。
3. 會交的那些情況，省多少？

**已經知道的**

- **GNOME**：視窗裡多半不行。Mutter 現在只用螢幕的主要那一層和游標那一層；讓視窗裡的影片用硬體的 overlay，兩份修改（[!2660](https://gitlab.gnome.org/GNOME/mutter/-/merge_requests/2660)、[!5204](https://gitlab.gnome.org/GNOME/mutter/-/merge_requests/5204)）都還是草稿。全螢幕時會考慮 subsurface（[!2211](https://gitlab.gnome.org/GNOME/mutter/-/merge_requests/2211)，GNOME 42）。以上是 2026-12-26 查的。
- **KDE**：KWin 從 Plasma 6.5 起支援 overlay（[!7795](https://invent.kde.org/plasma/kwin/-/merge_requests/7795)），說明寫影片能省很多電。但那時 AMD 的影片還不行（驅動少了兩個屬性），現在行不行沒有查到。Intel 的在 2026-11-27 因為顏色會變又關掉了（[!10501](https://invent.kde.org/plasma/kwin/-/merge_requests/10501)）。
- machopo 現在的內容是一張 XRGB 的 dmabuf，放在視窗底下的一個 subsurface（`crates/viz_platform/src/linux/dmabuf_host.rs`）。

**做的時候注意**

- 影片那一層是另一個 `wl_subsurface`，疊在網頁的上面，用 `wp_viewport` 縮放。
- NV12 的 dmabuf 先用 GBM 建。modifier 從 compositor 對那個 surface 的 dmabuf feedback 裡挑標了 scanout 的；沒有的話用 LINEAR。
- 全螢幕而影片比例和螢幕不同（16:10 的筆電）時兩邊會露出網頁。GTK 的做法是在影片後面墊一塊全黑的 surface，compositor 才能直接顯示（[GTK 的文章](https://blog.gtk.org/2024/04/)，只看了搜尋的摘要），所以有墊、沒墊都試。
- 顏色不對時，看 compositor 有沒有 `wp_color_representation`，用它說明是 BT.709、limited range。

**怎麼知道是誰畫的**：每次 commit 要一個 `wp_presentation` 的 feedback，看 `presented` 的 `zero_copy` 旗標：有的話就是原樣交給了螢幕硬體，用 OpenGL 合成的不算（協定的說明）。`drm_info` 可以對照哪個 plane 上有東西。

**怎麼量**

- 整台的耗電：拔掉電源線，讀 `/sys/class/power_supply/BAT*/power_now`。
- 顯示卡：`/sys/class/drm/card*/device/gpu_busy_percent`，和同一個資料夾的 `hwmon/hwmon*/power1_average`（或 `power1_input`）。

**可以多試的**：有 Plasma 的 session 時同一個程式再跑一次。要裝新的東西先問使用者。

**結果**（還沒量）

| 桌面 | 情況 | 畫法 | `zero_copy` 的比例 | 顯示卡（W） | 整台（W） |
| --- | --- | --- | ---: | ---: | ---: |
| | | | | | |

## Windows（做完了）

2026-12-26，Windows 11，RX 7900 XTX，4K 60 Hz。

**做得到的路**（`chain`；Chromium 也是這樣）：D3D12 的 NV12 texture 用共用的 handle 給一個 D3D11 的 device，複製進它的 NV12 swap chain（`YUV_VIDEO`），swap chain 建在 Browser 給的 composition surface 上。影片在網頁上面或下面都由螢幕硬體直接顯示，顏色和 shader 畫的差 1 以內。

- **texture 要這樣建**：heap 是 `SHARED`，旗標是 `ALLOW_RENDER_TARGET` 加 `ALLOW_SIMULTANEOUS_ACCESS`，少一個 D3D11 就打不開。FFmpeg 的 `AVD3D12VAFramesContext` 有 `heap_flags` 和 `resource_flags` 可以這樣要。
- **sandbox 裡可以**（`src/sandbox.rs`，和 GPU process 同樣的 policy）：建 texture、共用、建 swap chain、present 都在降權之後做得了。D3D11 的 device 要在降權之前建，約 40 ms；之後才建會失敗（`0x887a0004`）。

**做不到或沒有用的**

| 做法 | 結果 |
| --- | --- |
| D3D12 直接建 NV12 的 swap chain | 不收（`0x887a0001`） |
| Windows 11 的 composition swapchain API（`IPresentationManager`），D3D12 的 device | 建得起來、texture 也收，`Present` 回沒有實作 |
| 同一個 API，D3D11 或 D3D11On12 的 device | 不用複製，顏色也對，但是每一張都由 DWM 用顯示卡合成，等於沒省 |
| D3D11On12 的 device 建 NV12 的 swap chain | 由螢幕硬體顯示，但是複製時少了彩度 |

**省多少**（三輪，每次 8 秒；括號裡是最小到最大）

| 情況 | 畫法 | 顯示卡忙碌（程式＋DWM） | 整張卡（W） |
| --- | --- | ---: | ---: |
| 視窗，1080p 60 fps | `still` | 0.07% | 26.2（24.9–28.4） |
| | `composited` | 0.37% | 34.4（32.2–37.4） |
| | `chain` | 0.26% | 33.2（32.5–33.9） |
| | `overlay` | 0.67% | 32.1（31.9–32.6） |
| 全螢幕，4K 60 fps | `still` | 0% | 26.8（26.1–27.4） |
| | `composited` | 1.77% | 35.0（29.4–43.4） |
| | `chain` | 0.87% | 32.1（30.8–34.5） |
| | `overlay` | 1.65% | 32.7（32.2–33.3） |
| 視窗，1080p 30 fps | `still` | 0% | 31.8（31.5–32.4） |
| | `composited` | 0.17% | 35.9（35.8–35.9） |
| | `chain` | 0.12% | 35.1（34.9–35.3） |
| | `overlay` | 0.33% | 33.3（32.9–34.0） |

- `chain` 讓顯示卡少做三到五成，但是本來就很少。省的 1 到 3 W 多半落在來回的範圍裡。
- `composited` 的時候，這個程式的視窗（沒有邊框、在最上面）本來就由螢幕硬體直接顯示，DWM 不用合成，所以只剩 Viz 那一次可以省。machopo 真的視窗沒有查。
- 忙碌的百分比不能單獨看：工作少時顯示卡會降頻，`overlay` 忙得多，耗電卻沒有比較高。

**沒有試的**：筆電和內顯；Intel 和 NVIDIA；真的解碼器用上面的旗標解；真的 Viz（這裡只有一張網頁的圖和一部影片）；移動中的影片。

**重跑**（在 `prototype/windows/`）

```sh
cargo build --release
python measure.py target/release/bench.exe window 1080 60 3 8
target/release/sandbox.exe sandbox before
```

## 量完之後

把結果填進上面的表和最前面的狀態，程式放進 `prototype/macos/`、`prototype/linux/`。不要自己 commit，先給使用者看。

要不要做 L3、先做哪個平台，由使用者看數字決定。目前的看法：

| 量到的 | 建議 |
| --- | --- |
| macOS 省得明顯（重複量都看得出來） | 寫 L3 的 RFC，macOS 先做，Windows 照上面的路 |
| macOS 也落在雜訊裡 | L3 往後放，等要做 HDR 或 DRM 的影片時再做 |
| GNOME 只有全螢幕有用 | Wayland 排最後：它最難做，Browser 要檢查多個 plane 的 dmabuf，出錯會斷掉整條連線 |

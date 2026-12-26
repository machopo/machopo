# RFC 0258：L3 開始前要用原型回答的問題

L3 是把影片自己當一層交給作業系統，Viz 不用每張都和網頁重新合成一次。它主要的好處是省電，但**省多少沒有人量過**。寫 L3 的 RFC 之前，三個平台各做一個小程式，回答兩件事：做不做得到、省多少。原型不合併，放在 `prototype/`。

| 平台 | 做不做得到 | 省多少 | 狀態 |
| --- | --- | --- | --- |
| Windows | 做得到，要多一個 D3D11 的 device | 1 到 3 W，和雜訊差不多（桌機） | 做完，2026-12-26 |
| macOS | 做得到 | 全螢幕而且影片後面全黑：約 0.35 W，一成（筆電）；視窗裡約 0.1 W | 做完，2026-12-26 |
| Linux（Wayland） | GNOME 上只有全螢幕可以，而且影片底下只能是純黑 | 全螢幕時顯示卡不用再畫（原本約 18%）；整台省多少量不出來 | 做完，2026-12-26；KDE 沒有試 |

三個平台都做完了，L3 延後，理由在最後的「量完之後」。要在別的機器上重做時：先讀「三台都一樣的做法」，再看那個平台的那一節。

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

- 影片用 `CVPixelBufferCreate` 建 `420v`，要求背後是 IOSurface、Metal 能讀。色彩的 attachment 不能照影片標 BT.709，轉換函式要標 sRGB（下面的「結果」）。
- 每張換不同的 IOSurface；同一塊改了內容再設一次，Core Animation 看不出來有變【照記憶】。
- 改 layer 包在 `CATransaction` 裡，關掉隱式動畫，最後 `flush()`。

**怎麼量**：`measure.py` 讀的都不用密碼。

- 晶片各部分的耗電：IOReport 的「Energy Model」，有 GPU、CPU、記憶體和顯示引擎。`powermetrics` 只印得出前兩個；同時跑 `sudo powermetrics --samplers cpu_power,gpu_power` 核對過，GPU 差不到 2%。
- 每個 process 用 GPU 的時間：`ioreg -r -c AGXDeviceUserClient -l` 的 `accumulatedGPUTime`。**WindowServer 是 0，就是螢幕硬體直接顯示；不是 0，就是系統又合成了一次。**
- 整台的耗電：SMC 的 `PSTR`，每秒更新一次。電池的電流和電壓約一分鐘才更新一次，太慢。

**結果**（2026-12-26，`prototype/macos/`）：MacBook Air（M4），macOS 26.7.3，內建螢幕 60 Hz，解析度設成「看起來像 1470 × 956」（系統畫 2940 × 1912，再縮到 2560 × 1664）。

第 1 題：**一樣，但是標記要照 Chromium。** 和 `composited` 的截圖比 648 個點：

| 影片的標記 | 最多差 | 平均差 |
| --- | ---: | ---: |
| 原色和矩陣 BT.709、轉換函式 sRGB，`IOSurfaceColorSpace` 標 sRGB | 3 | 0.7 |
| 三個都標 BT.709 | 18 | 13.8，整片偏亮 |
| 不標 | 25 | 9.5 |

- 差到 3 的只有 2 個點。截圖會轉成 Display P3，兩邊各多一次取整，所以沒有要求到 2 以內。
- Chromium 也是把 BT.709 的轉換函式換成 sRGB（`ui/gfx/mac/color_space_util.mm`，同一天讀的）。解碼器給的畫面多半照影片標 BT.709【推論】，交出去之前要改。
- wgpu 沒有設 `CAMetalLayer` 的 `colorspace`；設成 sRGB 截圖完全一樣，所以現在的內容就是被當成 sRGB。
- `CALayer` 和 `AVSampleBufferDisplayLayer` 的顏色一樣，全螢幕時也一樣。截圖是系統另外合成的，看不到螢幕硬體直接顯示時的樣子，所以另外用眼睛比過（2026-12-26）：`L3FREEZE=1 bench compare full 2160 60 20`，同一張圖用 `black` 和 `avlayer` 每 2 秒互換（量過，WindowServer 的 GPU 時間跟著在 7% 和 0% 之間換），**看不出差別**。

第 2 題（用電池，亮度 50%；每種三輪，每次 8 秒；整台的括號裡是最小到最大）：

| 情況 | 畫法 | GPU（mW） | CPU（mW） | 記憶體＋顯示引擎（mW） | WindowServer 的 GPU 時間 | 整台（W） |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| 視窗，1080p 60 fps | `still` | 2 | 30 | 109 | 0.1% | 3.34（3.26–3.41） |
| | `composited` | 102 | 40 | 362 | 6.4% | 3.76（3.69–3.82） |
| | `layer` | 46 | 58 | 332 | 7.6% | 3.70（3.50–3.87） |
| | `avpage` | 0 | 30 | 374 | 0% | 3.64（3.59–3.68） |
| 全螢幕，4K 60 fps | `still` | 0 | 13 | 77 | 0% | 3.18（3.16–3.22） |
| | `composited` | 60 | 37 | 327 | 0% | 3.52（3.48–3.56） |
| | `layer` | 109 | 54 | 444 | 12.0% | 3.71（3.61–3.85） |
| | `avpage` | 108 | 34 | 420 | 11.7% | 3.69（3.58–3.87） |
| | `black` | 66 | 42 | 338 | 8.7% | 3.52（3.48–3.57） |
| | `avlayer` | 0 | 27 | 306 | 0% | 3.18（3.14–3.25） |
| 視窗，1080p 30 fps | `still` | 1 | 21 | 95 | 0.1% | 3.61（3.51–3.72） |
| | `composited` | 51 | 38 | 328 | 4.2% | 3.84（3.72–4.03） |
| | `layer` | 23 | 37 | 305 | 4.0% | 3.86（3.66–4.10） |
| | `avpage` | 0 | 38 | 354 | 0% | 3.71（3.67–3.79） |

`black` 是 `layer`、`avlayer` 是 `AVSampleBufferDisplayLayer`，兩種背後都全黑；`avpage` 是 `AVSampleBufferDisplayLayer` 放在網頁上面。視窗 60 fps 的 `still` 只算兩輪：第一輪時別的程式還在畫。

- **全螢幕、背後全黑，用 `AVSampleBufferDisplayLayer`：省約 0.35 W，一成**，降到和沒有播影片時差不多。後來 `still`、`composited`、`avlayer` 又跑了六輪，結果一樣；九輪逐輪相減都是省的，0.18 到 0.45 W。
  - 晶片的計數器只看得到其中約 0.08 W，其他的省在哪裡不知道。不像是螢幕變暗換來的：系統回報的背光沒有變，用眼睛看也沒有差別。
- **全螢幕而影片後面還有網頁時，自己一層反而多用約 0.2 W。** 現在的畫法整個螢幕只有一層，已經由螢幕硬體直接顯示；多一層，系統就要用 GPU 合成。影片是 1080p 時也一樣（各量一次）。
- **直接設 `contents` 的 `CALayer`，系統每次都用 GPU 合成**，視窗、全螢幕、背後全黑都是。所以全螢幕時省不到。
- **視窗裡省約 0.1 W（整台的 3%）**：60 fps 時 `avpage` 和 `composited` 比，八輪裡有七輪省，平均 0.11 W，晶片的計數器也是約 0.1 W。30 fps 時計數器只少約 0.03 W，整台的看不出來。
- `avpage` 和 `layer` 比，GPU 少 46 mW，但是顯示引擎和記憶體多了 42 mW，幾乎抵銷。所以 Chromium 的註解在視窗裡是對的：用 `AVSampleBufferDisplayLayer` 不省電。
- Chromium 的全螢幕省電模式（`kFullscreenLowPowerBackdropMac`）條件也是影片上面沒有東西、後面全黑，但是預設關著（`ca_renderer_layer_tree.mm`，同一天讀的）：2023-06-05 關掉，commit `f593ba5d9c` 寫的理由是換成 `CALayer` 不是同時生效，看得到閃一下（crbug 1441762；我們沒有看過）。Firefox 在 Apple Silicon 上一直開著，全螢幕時不換。

第 3 題：**可以。** 上面的數字都是掛在遠端的 `CAContext` 裡量的：一個根 layer 底下放網頁的 `CAMetalLayer` 和影片那一層，用 `CALayerHost` 顯示。直接掛在視窗自己的樹裡，顏色和 GPU 的時間都一樣。

**沒有試的**：影片上面有控制列的時候；真的解碼器給的畫面；真的 Viz（這裡只畫兩個方塊，真的多半更花 GPU）；移動或捲動中的影片（`AVSampleBufferDisplayLayer` 不跟著 `CATransaction` 更新）；其他解析度設定、ProMotion 和外接螢幕；Intel 的 Mac。

**重跑**（在 `prototype/macos/`）

```sh
cargo build --release
caffeinate -di python3 measure.py target/release/bench full 2160 60 3 8 still composited layer black avlayer avpage
```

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

**結果**（2026-12-26，`prototype/linux/`）：Ryzen AI 9 HX 370 的筆電（內顯 Radeon 890M），Fedora 45、GNOME 51.2，2256 × 1504、60 Hz、縮放 133%。螢幕放不下 2560 × 1440，視窗改成 2048 × 1152，影片照樣是 1920 × 1080。

第 1 題：**全螢幕可以，視窗裡不行。**

| 情況 | 影片底下 | `zero_copy` | GNOME 記下的理由 |
| --- | --- | ---: | --- |
| 視窗 | 網頁 | 0% | 只考慮剛好蓋滿整個螢幕的視窗 |
| 全螢幕，影片沒蓋滿 | 網頁的那張圖 | 0% | 看得見的有兩層，底下那層不是純黑的 `wp_single_pixel_buffer` |
| 全螢幕，影片沒蓋滿 | 純黑的 `wp_single_pixel_buffer` | 100% | |
| 全螢幕，影片蓋滿 | 網頁的那張圖（完全蓋住） | 100% | |

- 交出去的時候，螢幕的主要那一層讀的就是影片的 NV12，位置和縮放都由硬體做。原始碼在 mutter 的 `meta-compositor-view-native.c`（`find_candidate`）和 `meta-window-actor-wayland.c`（`meta_window_actor_wayland_get_scanout_candidate`）。
- 所以 Viz 要知道影片後面整片是黑的，並且把網頁那一層拿掉；上面有控制列的時候就不行了。
- 顏色：GNOME 合成時和 shader 畫的差 1 以內（截圖比的）。交給硬體時截不到，用同一張圖兩種畫法輪流，人眼看不出差別。
- **通知在畫面上時，GNOME 全部自己合成。** 這個計數也可能卡住：這台原本一張都不交，連最單純的全螢幕視窗也是，記錄寫 `unredirect inhibited`，把計數歸零之後才正常。測之前用 `prototype/linux/` 的 `bench composited full 1080 60 3` 確認有 `zero-copy`。

第 2 題：**現在還沒有，差在圖片的 modifier。** 全螢幕時 GNOME 想直接交出去，但 machopo 用的 modifier（`0x2000000104abb04`）螢幕讀不了；machopo 自己開全螢幕也是這樣。照 GNOME 在全螢幕時給那個 surface 的 dmabuf feedback 重做圖片（`0x200000010467b04`）就是 100%。這樣省掉的是 GNOME 的那一次，不需要 L3，所有全螢幕的網頁都有用。

兩個 modifier 都是壓縮過的（AMD 的 DCC），差在壓縮的說明資料：原本的只有顯示卡讀得懂，換過的多一份給螢幕硬體讀。別的顯示卡會不會也這樣，2026-12-26 讀 Mesa 和核心的程式查的，**沒有在上面試過**：

| 顯示卡 | 驅動優先挑的，螢幕讀得了嗎 |
| --- | --- |
| AMD，Vega 到 RX 7000、Ryzen AI 300（GFX9 到 GFX11.5） | 讀不了：Mesa 把畫起來最快的排在最前面（`ac_surface.c` 的 `ac_get_supported_modifiers`），核心的清單裡沒有那一種（`amdgpu_dm_plane.c`） |
| AMD，RX 9000（GFX12） | 讀得了 |
| Intel，第 9 代之後 | 多半讀得了：Mesa 分數最高的（`isl_drm.c`）都在核心同一代的清單裡（`intel_fb.c`） |
| NVIDIA | 沒有查 |

KWin 和 wlroots 也會給 surface 直接上螢幕用的清單（讀的，沒有試）。其他瀏覽器：Chromium 只讀一次預設的，Firefox 只在 Nightly 照 surface 的換，WebKit（WPE）會換。

第 3 題（拔掉電源線，亮度固定；視窗 60 fps 和全螢幕四輪、30 fps 三輪，每次 10 秒；括號裡是最小到最大）：

| 情況 | 畫法 | `zero_copy` | 顯示卡忙碌（程式＋GNOME） | 整台（W） |
| --- | --- | ---: | ---: | ---: |
| 全螢幕，4K 60 fps | `still` | | 0% | 7.66（7.18–8.02） |
| | `composited`，現在的 modifier | 0% | 10.5% ＋ 7.5% | 8.34（7.70–8.82） |
| | `composited`，換過 modifier | 100% | 10.5% ＋ 0% | 8.55（8.37–8.72） |
| | `layer`，底下純黑 | 100% | 0% ＋ 0% | 8.29（8.04–8.53） |
| 視窗，1080p 60 fps | `still` | | 0% | 7.35（7.01–7.76） |
| | `composited` | 0% | 7.8% ＋ 6.2% | 7.78（7.51–8.06） |
| | `layer` | 0% | 0% ＋ 5.7% | 7.88（7.85–7.93） |
| 視窗，1080p 30 fps | `still` | | 0% | 7.08（6.88–7.31） |
| | `composited` | 0% | 3.5% ＋ 1.6% | 7.38（7.15–7.71） |
| | `layer` | 0% | 0% ＋ 4.4% | 7.52（7.51–7.52） |

- **整台的 W 不能拿來比畫法**：電池回報的電流跟得很慢，同一種畫法會因為前一個跑的是什麼差到 0.7 W。看得出的只有播影片比不播多：同一輪裡多 0.3 到 0.8 W，L3 省的不會超過播影片多花的。要比的話每種要先跑半分鐘以上再開始讀。
- 全螢幕換過 modifier 的只算兩輪、`layer` 只算三輪：其他幾輪 GNOME 中途又自己合成（多半是有通知），沒有算進去。
- 忙碌的百分比不能單獨看，理由和 Windows 的一樣：工作少時顯示卡會降頻。

**沒有試的**：KDE；Intel 和 NVIDIA；真的解碼器給的畫面；影片上面有控制列的時候。

**重跑**（在 `prototype/linux/`）

```sh
cargo build --release
python3 measure.py target/release/bench full 2160 60 3 8 still today composited black
```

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

要不要做 L3、先做哪個平台，由使用者看數字決定。量之前的看法：

| 量到的 | 建議 |
| --- | --- |
| macOS 省得明顯（重複量都看得出來） | 寫 L3 的 RFC，macOS 先做，Windows 照上面的路 |
| macOS 也落在雜訊裡 | L3 往後放，等要做 HDR 或 DRM 的影片時再做 |
| GNOME 只有全螢幕有用 | Wayland 排最後：它最難做，Browser 要檢查多個 plane 的 dmabuf，出錯會斷掉整條連線 |

三個平台量完，使用者先決定縮小成全螢幕的影片、macOS 先做，寫了 [RFC 0272](../0272-fullscreen-video-layer/README.md) 的草稿；看過草稿後，**同一天決定整個 L3 延後**（2026-12-26；`README.md` 已決定的事項第 10 條）。量到的是：

- **值得做的只有一種情況：全螢幕、影片後面全黑、上面沒有東西。** macOS 省約一成；GNOME 也只有這時候能交給螢幕硬體，但省多少量不出來。
- **視窗裡的先不做**：macOS 約 0.1 W，GNOME 做不到，Windows 落在雜訊裡。
- 所以要做的話，L3 可以縮小成「全螢幕的影片」，macOS 先做，用 `AVSampleBufferDisplayLayer`；其他情況照現在的合成。Viz 要知道影片後面整片是黑的、上面沒有控制列，條件不成立就換回來。
- 控制列出現和消失時會在兩種畫法之間切換。同一張圖互換看不出來，影片在動的時候會不會閃或跳一張，沒有試；怎麼試寫在 RFC 0272 的 `details.md`。
- **Linux 不做**：影片自己一層和全螢幕時換 modifier 都先不做，理由和什麼時候再考慮在 `README.md` 已決定的事項第 9 條和「之後的可能」。

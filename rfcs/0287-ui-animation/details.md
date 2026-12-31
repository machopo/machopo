# RFC 0287 的細節：介面的動畫

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

Chromium 的說法是 2026-12-30 從它的 `main`（`8a168e80`）讀的原始碼，沒有在真的 Chrome 上跑過。Safari 的數字是從錄影量的。

## 做之前的介面怎麼畫

動畫接在哪裡，2026-12-30 讀 `53f5667ba`：

| 部分 | 做之前 | 改了什麼 |
| --- | --- | --- |
| `ViewTree::paint`（`crates/ui/src/tree.rs`） | 只重錄要求重畫的 view；沒變的照新的位置重用。layer 的位置變了就給新的 `Frame`，不重錄 | 換位置的走法、進場和退場的 layer 在這裡加 |
| `View::paints_to_layer`、`scroll_offset` | 氣泡、浮出的側邊欄和捲動的清單各是一個 layer，附 `invalidation` | 只移動、縮放、淡化的 frame 裡 `invalidation` 是空的；釘著的側邊欄也自己一個 layer |
| `BrowserView::update`（`crates/shell/src/browser_view.rs`） | 先 `sync_ui`（整個 `UiState` 重建一次，比過有變才重新描述），再畫、再合成 | 動畫的一格跳過 `sync_ui` 和 `place_web_views` |
| `PropertyTrees` | `update` 每次重建，只放 clip 節點 | 進場、退場的放 `TransformNode` 和 `EffectNode`（`RenderSurfaceReason::Opacity`，兩個以上的 layer 才真的用 render surface） |
| `on_ui_begin_frame` | 處理合併的視窗大小；沒畫東西時回答 `DidNotProduceFrame`。Viz 等到回答才送下一格，所以 UI thread 慢的時候不會排隊 | 也推進動畫 |
| `UiFrameSinkEvent::BeginFrame` | 不帶參數 | 帶著 `BeginFrameArgs`（`frame_time`、`interval_ms`） |
| `TabStripProps` | 標題和目前的索引 | 加上 `TabId` |
| 側邊欄的列 | 已經用 `TabId` 當 key | 沒有改 |
| 要離開的側邊欄 | `Display::None`，這次 `paint` 就不見 | 和拿掉的 view 走同一條退場的路 |

layer 只移動時，raster 的比例是裝置的（`ideal_contents_scale`），所以 tile 沿用；縮放時比例跟著變，每格重新 raster，所以氣泡的縮放要能固定 raster 的比例（`README.md` 的「自己有 layer 的東西進場和退場」）。

## 彈簧

臨界阻尼：最快到達、又不會衝過頭的那一種。參數是時間長度 `d`，`ω = 2π / d`。從離目標 `x₀`、速度 `v₀` 開始，過了 `t`：

```
x(t) = (x₀ + (v₀ + ω·x₀)·t) · e^(−ω·t)
v(t) = (v₀ − ω·(v₀ + ω·x₀)·t) · e^(−ω·t)
```

從靜止開始時還剩多少：

| 過了 | 還剩 |
| --- | --- |
| `0.25 d` | 53% |
| `0.5 d` | 18% |
| `d` | 1.4% |
| `1.5 d` | 0.1% |

- 換目標：`x₀`、`v₀` 用當下的，兩者都連續。
- 停下來：離目標不到 0.1 CSS px（透明度是 1/255 以下）、速度也夠小時，直接放到目標。0.1 CSS px 在 4 倍的螢幕上也不到半個 physical px，所以 `ui` 不用知道螢幕的比例。移動 260 CSS px 的側邊欄大約在 `1.5 d` 停。
- `v₀` 朝著目標很快時還是會衝過頭一點點。寬度和透明度畫的時候夾在範圍裡，不改彈簧的狀態。

`ω = 2π / d` 是 Apple 的 [Animate with springs](https://developer.apple.com/videos/play/wwdc2023/10158/) 給的剛性（質量 1，`(2π / d)²`），所以同一個 `d` 和 SwiftUI 不彈的彈簧是同一條線。它的阻尼係數的公式有人在 [Apple 的論壇](https://developer.apple.com/forums/thread/739811)說寫錯了；這裡不用它，臨界阻尼的係數是 `2ω`，由上面的式子定。

### 會彈的

SwiftUI 的彈簧另外有「彈多少」。量到的 Safari 只有氣泡會彈，所以只有它用。彈 `b` 時阻尼是 `ζ = 1 − b`（`b = 0` 就是上面的臨界阻尼），`ω` 一樣，另外 `ω′ = ω·√(1 − ζ²)`：

```
x(t) = (x₀·cos ω′t + (v₀ + ζω·x₀)/ω′ · sin ω′t) · e^(−ζω·t)
v(t) = (v₀·cos ω′t − (ω²·x₀ + ζω·v₀)/ω′ · sin ω′t) · e^(−ζω·t)
```

- 從靜止開始時，第一次到目標是在 `(π − acos ζ) / ω′`，最多衝過頭 `e^(−πζ/√(1 − ζ²))`。氣泡（320 ms、`ζ = 0.8`）是 212 ms 和 1.5%；錄影量到 1.6%。
- 縮放停下來的界線是 1/4000：最大 800 CSS px 的東西，邊緣差不到 0.1 CSS px。
- 透明度用同一種彈簧，和大小一起走；畫的時候夾在 1 以內。

machopo 的捲動（`crates/compositor/src/scroll_curve.rs`）是另一種做法：固定時間的曲線，換目標時算出起點的斜率接上速度。它是照 `cc::ScrollOffsetAnimationCurve` 給捲動用的，時間由距離決定，而且 `ui` 不依賴 `compositor`，所以不共用。

## 誰來算

| | `ui` 在 UI thread 上（選的） | 系統的動畫 | compositor 或 Viz |
| --- | --- | --- | --- |
| 網頁卡住時 | 順，UI thread 不等 renderer | 順 | 順 |
| UI thread 卡住時 | 停 | 順 | 順（只有移動和透明度） |
| 改內容的（分頁變寬、變色） | 可以 | 每格還是要重畫 | 每格要回 UI thread |
| 平台 | 一份 | 三份 | 一份，但要先做通用的動畫 |
| 測試 | 自己給時間 | 只能看 | 自己給時間 |

UI thread 上會擋住動畫的主要是它自己畫和合成的時間，所以驗收時量這個（`progress.md` 的「數字」）。

## Chromium 的數字

| 什麼 | 時間 | 曲線 | 位置 |
| --- | --- | --- | --- |
| 分頁移動、開、關 | 200 ms | `EASE_OUT`（`BoundsAnimator` 的預設） | `tab_container.cc` 的 `AnimateViewTo` |
| 分頁的 hover | 200 ms | 進 `EASE_OUT`、出 `EASE_IN` | `glow_hover_controller.h` |
| 工具列按鈕的 hover | 250 ms | | `ink_drop_impl.cc` 的 `kHighlightFade*OnHoverChangeDuration` |
| 側邊的分頁列浮出、收回 | 250、200 ms，透明度 100 ms | `EASE_IN_OUT_EMPHASIZED` | `common_animation_values.h` 的 `kShortExpand*` |
| 側邊的分頁列展開、收合 | 400、350 ms；只排一次的平台 300、250 ms | `EASE_IN_OUT_EMPHASIZED`；`ACCEL_80_DECEL_20` | `common_animation_values.cc` |
| 側面板（書籤、閱讀清單）開關 | 350 ms | `ACCEL_45_DECEL_88`；只排一次的平台 `ACCEL_80_DECEL_20` | `side_panel_animations.cc` |

2026-12-31 為了第 2 段另外讀的：

- 氣泡（`bubble_dialog_delegate_view.cc`）自己沒有進場和退場的動畫。
- `cc::PictureLayerImpl::ShouldAdjustRasterScale`：transform 在動時不換 raster 的比例，除非畫面上的比 raster 的大太多；標了 `will-change: transform` 的，動畫停下來也不換。machopo 的介面自己知道最後的大小，所以從頭就用裝置的比例。

網頁的大小在側邊的東西展開時怎麼變（`common_animation_values.h` 的 `PanelAnimationType`）：

| 做法 | 哪些平台 |
| --- | --- |
| `kContinuousFrameResizeWithSurfaceSync`：每格都改，位置變時和網頁的 surface 同步 | macOS（Apple Silicon） |
| `kContinuousFrameResize`：每格都改 | macOS（Intel） |
| `kClipAndSingleReflow`：照最後的大小排一次，中間裁切 | Windows、Linux 和其他 |

減少動態效果（`gfx::Animation::ShouldRenderRichAnimation`）：關掉時 `RichAnimationDuration` 是零，分頁的 hover 也不淡入。來源是 macOS 的 `accessibilityDisplayShouldReduceMotion`、Windows 的 `SPI_GETCLIENTAREAANIMATION`（沒有這個設定時看是不是遠端桌面）、Linux 的 portal 和 GTK 的設定。

## Linux 的減少動態效果

2026-12-31 查的：

- 桌面的 portal（[`org.freedesktop.portal.Settings`](https://raw.githubusercontent.com/flatpak/xdg-desktop-portal/main/data/org.freedesktop.portal.Settings.xml)）有 `org.freedesktop.appearance` 的 `reduced-motion`：`u`，0 是沒有偏好、1 是減少，其他的值當成 0。[2026 年 1 月的 1.21](https://phoronix.com/news/XDG-Desktop-Portal-1.21) 才加的，舊的桌面沒有。
- GNOME 本來就有的 `org.gnome.desktop.interface` 的 `enable-animations` 也問得到，是布林值。
- [Chromium](https://raw.githubusercontent.com/chromium/chromium/main/ui/gfx/animation/animation_linux.cc) 兩邊都看：portal 說減少，或 GTK 的 `gtk-enable-animations` 關掉，就沒有動畫。
- 照做，但 GTK 的那個改問 `enable-animations`，因為 machopo 不連結 GTK。兩個都問不到時當成沒有設。
- 用 `Read`，不用 `ReadOne`：後者是介面的第 2 版才有。`Read` 的值多包一層 variant，讀的時候往裡拆。
- 用 `zbus` 問：它已經由 `keyring` 帶進依賴樹。沒有一定裝著的指令可以問 portal，不像開別的程式有 `xdg-utils`。

## Safari 的數字

2026-12-30 的兩段錄影：Safari 27.2、macOS 26.7.3，60 Hz（一格 16.7 ms），深色，分頁在上面。讀每一格裡圖示的位置或一塊區域的亮度，再找最接近的彈簧（不彈；氣泡讓阻尼也自由）。「差」是每格的位置和算出來的差多少，用整段的距離當 100%。

| 動作 | 時間長度 `d` | 差 | 樣子 |
| --- | --- | --- | --- |
| 開分頁（2→3 兩次、3→4） | 211、212、211 ms | 0.4% | 新的分頁一開始就不透明，內容照最後的寬度排好，從右邊滑進來；其他的同時變窄 |
| 關最後一個分頁（3→2） | 211 ms | 0.3% | 關掉的那一格就不見，其他的馬上變寬 |
| 用滑鼠連關中間的分頁 | 沒有另外算 | | 關掉的那一格就不見，後面的往左補；寬度不變，滑鼠離開分頁列才一起變寬 |
| 收回側邊欄 | 344 ms | 0.1% | 整塊往左滑出去，工具列和分頁列同時變寬 |
| 打開側邊欄 | 345 ms | 0.1% | 從左邊滑進來。前幾格掉了，用後面的算 |
| 分頁的縮圖卡片出現 | 198 ms | 1.2% | 只有淡入，沒有移動和縮放 |
| 選單消失 | 225 ms | 1.2% | 只有淡出 |
| 分頁的 `×`，滑鼠移開後 | 211、150 ms | 1.1% | 淡出 |
| 氣泡出現（網址列左邊的圖示） | 321 ms，阻尼 0.80 | 0.03% | 以箭頭為中心從 0 放大，最多到 101.6% 再縮回來；透明度和大小一起走，不多跑 |
| 氣泡消失 | 看起來是一格 | | 前面 0.2 秒沒有新的畫面，分不出是沒有動畫還是掉了格 |
| 一般網頁，開、關側邊欄 | 約 460、480 ms | 1.9%、1.2% | 新舊兩張畫面原地交叉淡化，都不移動；新的一開始就是最後的大小 |
| 選單、網址列的建議出現 | 一格 | | 沒有動畫 |
| 按鈕和分頁的底色 | 一格 | | 亮和暗都沒有動畫 |
| 分頁的 `×`，滑鼠移上去 | 一、兩格 | | 沒有動畫 |

- 分頁讓阻尼也自由時，最接近的是 `d` 約 180 ms、阻尼 1.1（1 是不彈，更大是更慢停），差 0.1%。用 210 ms 和 1.0 時，差最多的一格是 2.7 CSS px（整段移動 363 CSS px），不值得多一個參數。
- 側邊欄讓阻尼自由時是 348 ms 和 0.99，就是不彈。
- 縮圖卡片在關掉分頁時幾乎馬上不見（約 70 ms），但那幾格錄影掉了格，不拿來用。
- 起始頁面在側邊欄滑動時每格都重新置中，也就是每格都照新的寬度排。它不是一般的網頁；一般的網頁只排一次，見表。
- 一般網頁上，側邊欄自己還是 344 和 345 ms。打開時側邊欄先動了一格，網頁才開始淡化，應該是在等新的畫面（推測，錄影看不出原因）。
- 交叉淡化的曲線和彈簧差得比較多，約 0.4 秒走完。做的時候照用彈簧（470 ms），不為它多加一種走法。

**沒有量到的**：

- 重的網頁在開關側邊欄時怎麼變：錄的那一頁很快就有新的畫面。
- 動畫跑到一半又改變主意：錄影裡連關的間隔都比動畫長。
- 在中間插進新分頁。

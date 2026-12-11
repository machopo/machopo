# RFC 0049：compositor 的動畫

- 開始日期：2026-10-16
- 狀態：❌ 否決：2026-12-11（現在不值得做：沒有量到的需求，加的是 main thread 和 compositor thread 各算一份動畫的機制；草稿是 2026-10-16 的，沒有照之後的現況改寫；剩下的列在「之後的可能」）
- 細節：`details.md`

## 摘要

照 Chromium，把 `transform` 和 `opacity` 的動畫交給 compositor thread 跑：Blink 判斷能不能交（`CompositorAnimations::CheckCanStartAnimationOnCompositor`），cc 的 `AnimationHost`、`KeyframeModel` 在 impl thread 上用 frame 的時間算值、改 property tree，main thread 只在開始時同步，照樣自己 tick、發事件。範圍（要不要做 render surface，`will-change` 要不要一起做）沒有決定。

**2026-12-11 否決**：現在不值得做（理由在「已決定的事項」），還沒做的列在「之後的可能」。這份是 2026-10-16 的草稿，下面各節和 `details.md` 的「現況（2026-10-16）」沒有照之後的現況改寫；之後變了的有三件：

- compositor 的 property tree 的矩陣和 Viz 的 affine quad 做了（[RFC 0137](../0137-layer-transforms/README.md)，2026-11-29）。
- effect tree 和 render surface 做了（[RFC 0138](../0138-render-surfaces/README.md)，2026-11-30）。
- 軟體 renderer 拿掉了，所有模式都用 wgpu（[RFC 0056](../0056-wgpu-everywhere/README.md)，2026-10-18）。

所以原本估的四段裡，剩下的只有動畫本身：有動畫的 `transform`、`opacity` 成為合成理由，和 impl thread 的動畫。

## 動機

RFC 0048（transition、CSS animation 和 Web Animations）的動畫全部在 main thread 上跑：每個 frame 重算動畫的元素的 style、重新 paint、re-raster 它所在的 layer；JS 忙的時候動畫會停（Chrome 的 `transform`、`opacity` 動畫不會）。RFC 0048 原本把這件事排成它的第 4 段，2026-10-16 決定移到這份（RFC 0048 的第 23 條）：它要改的是 paint 的 layerize、compositor 和 Viz 的架構，和 0048 的動畫模型分得開。

要解決的 `docs/limitations.md` 的限制：

- 「Transition 和 CSS animation」那一條的「全部在 main thread 上：每個 frame 重算動畫的元素的 style、重畫和重新 raster 它所在的 layer，JS 忙的時候不動」。
- 「Compositor、layer 和 input」的「transform 和 opacity 本身也不成為 layer（等有 `will-change`、動畫這類合成理由）」的動畫的部分。
- 「Viz、GPU 和記憶體」的「`DrawQuad` 只有平移」（做 affine 的 quad 時）。

2026-12-11：第三條已經由 RFC 0137 解決；前兩條照舊成立，留在 `docs/limitations.md`。

**不在範圍內**：`filter`、`background-color` 等 Chrome 也能交給 compositor 的其他 property；3D transform（machopo 沒有）；scroll-driven animation。

## 設計概要

做完之後，`transform` 或 `opacity` 的 transition、CSS animation 和 `element.animate()`，在能交給 compositor 時（範圍沒有決定），JS 忙的時候照樣在動；每個 frame 不再重算 style、re-raster，只畫已經 raster 好的 layer。`getComputedStyle`、`currentTime`、事件和 promise 的行為不變（main thread 照樣 tick）。

## 詳細設計

草稿：現況和要改的地方在 `details.md` 的「現況（2026-10-16）」，選項在「選項的比較」。

### 測試

（草稿）`compositor` 和 `viz` 的單元測試（有矩陣、opacity 的 quad 和 property tree）、`browser` 的端對端測試（照 `scrolling_goes_on_while_script_keeps_the_main_thread_busy` 的做法：script 讓 main thread 忙的時候，動畫照樣出 frame）、reftest（有 transform、opacity 的 layer 畫得和沒有 layer 時一樣）。

### 分階段

（草稿）大致是：paint 的 compositing reason 和 compositor 的 property tree（矩陣、effect tree）；Viz 的 affine quad 和 opacity（兩個 renderer）；impl thread 的動畫和 main thread 的同步；（看範圍）render surface。

## 缺點

compositor、Viz 和兩個 renderer 都要改；軟體 renderer 要做逆矩陣取樣和邊緣的 AA；main thread 和 impl thread 各算一份動畫的值，要保持一致（開始時間、暫停、seek 時重新交出）。

## 理由和其他做法

見 `details.md` 的「選項的比較」。不做的話，動畫照舊在 main thread、每個 frame re-raster，JS 忙時會停。

## 先例

- **Chromium**：Blink 的 `CompositorAnimations` 判斷、`Animation::StartAnimationOnCompositor` 把 keyframe 和 timing 轉成 cc 的 `KeyframeModel`；cc 的 `AnimationHost` 在 impl thread 上 tick，改 property tree 的 transform node 和 effect node，`AnimationEvents` 把開始的時間送回 main thread（`NotifyAnimationStarted`）；有動畫的 transform、opacity 是 compositing reason（`CompositingReason::kActiveTransformAnimation`、`kActiveOpacityAnimation`）；群組 opacity 用 render surface。
- **Gecko**：WebRender 的 `AnimationInfo`，`transform`、`opacity` 等在 compositor 上跑。

## 已決定的事項

1. **否決：現在不做**（2026-12-11，使用者）。
   - 沒有量到的需求：沒有哪個頁面的動畫掉 frame 的紀錄，動畫在 main thread 上花多少也沒有量過。
   - 它加的是機制，不是拿掉工作：main thread 和 impl thread 各算一份動畫的值，要一直保持一致（開始時間、暫停、seek 時重新交出）。
   - 草稿過時了（摘要列的三件）。要做的話，照當時的 compositor 另開一份 RFC，不接著這份改。
   - 不選延後：延後是這份文件之後接著做，它已經接不下去。
   - 不選現在重新擬稿或重新量測：沒有人要做的草稿會再過時；量測是決定要做的時候才需要的，那時的數字才有用。
   - `docs/limitations.md` 的兩條限制（動畫全部在 main thread 上；transform 和 opacity 本身不成為 layer）照舊，它們就是這個缺口在現況文件裡的紀錄。

## 待決定

沒有（否決）。原本的三題：軟體 renderer 要不要畫 affine 的 quad 不存在了（軟體 renderer 拿掉了）；範圍和 `will-change` 在「之後的可能」。

## 之後的可能

重新開這件事時，另開一份 RFC。還沒做的：

1. **先量**：一個有 `transform` 動畫的頁面，JS 忙和不忙時各出幾個 frame、每個 frame 的 style、paint、raster 花多少，和 Chrome 比。量到差距才值得做。
2. **合成理由**：有動畫的 `transform`、`opacity` 是 compositing reason（Chromium 的 `CompositingReason::kActiveTransformAnimation`、`kActiveOpacityAnimation`），元素自己成為 layer；現在它們本身不成為 layer。
3. **impl thread 的動畫**：Blink 的 `CompositorAnimations` 判斷能不能交，cc 的 `AnimationHost`、`KeyframeModel` 用 frame 的時間算值、改 property tree；main thread 開始時同步、照樣自己 tick 和發事件，開始的時間送回 main thread。
4. **`will-change`**：先解析，再做成 compositing reason；script 每個 frame 捲的 `overflow: hidden` 也用得到。
5. **範圍**：原本的 C1、C2 差在要不要做 render surface，render surface 已經有了，這一題要照那時的 compositor 重新比。
6. 更之後：`filter` 的動畫、scroll-driven animation 在 compositor 上跑。

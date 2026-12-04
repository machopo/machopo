# `viz_platform`

Viz 的平台視窗呈現與系統 VSync 邊界（對應 Chromium 的 `//ui/gfx`、`//ui/gl` 與 `//components/viz/service/display_embedder` 平台層）。

## 職責與邊界

- **隔離所有視窗合成與 VSync 相關的平台 FFI `unsafe`**：`viz`、`shell` 與 `browser` 維持 `unsafe_code = "deny"`，所有需要對接 OS 合成器（DirectComposition、Core Animation、Wayland）與顯示器 VSync 的原生程式集中在此 crate，並由 `soundness.md` 與 `scripts/sanity.py unsafe` 守門。
- **嚴格不依賴 `winit` 與上層瀏覽器 crate**：只接受標準 `raw-window-handle` 原生 handle（由 `scripts/sanity.py deps` 強制禁止依賴 `winit`、`browser`、`renderer`、`dom*`、`shell`、`ui`、`viz`），以便未來替換視窗宿主時零改動沿用。
- **不給 renderer 側依賴**：屬於 Browser 側 crate（由 `scripts/sanity.py boundary` 強制守門）。

## 主要抽象

- `VSyncSource` 與 `SoftwareVSyncSource`（`src/vsync.rs`）：以真實顯示器 VSync（push channel）或無漂移固定步進軟體計時器（`advance_interval`）驅動 Viz 的 `BeginFrame` 節拍；支援閒置停用（`set_active(false)`）。
- `PlatformPresenter`、`SurfacePresenter`、`FrameTarget` 與 `NativeWindowHandles`（`src/presenter.rs`）：區分視窗層級狀態（`resize`、`set_background_color`）與內容呈現槽（`acquire_target`、`present`），內建 `Outdated`/`Lost` 原地重配單次重試（`acquire_surface_with_retry`），並為日後多層 OS 合成樹與 `wgpu-hal` BufferQueue 預留擴展邊界。

## 測試

```sh
cargo test -p viz_platform
python scripts/sanity.py unsafe
python scripts/sanity.py deps
python scripts/sanity.py boundary
```

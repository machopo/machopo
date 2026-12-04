# `viz_platform` 的 soundness

這份文件說明 `viz_platform` 的安全邊界、平台 handle 生命週期與執行緒歸屬規則，以及每一處 `unsafe` 的安全論證。`viz_platform` 是 workspace 裡除了 `bindings` 與 `ipc` 以外唯一允許撰寫 `unsafe` 的 crate（由 `scripts/sanity.py unsafe` 守門），專門隔離作業系統視窗合成器與顯示器 VSync 的 FFI 呼叫。

## 結論

- **目標**：不寫 `unsafe` 的上層 crate（`viz`、`shell`、`browser`）僅透過 `viz_platform` 的 safe API 操作視窗呈現與 VSync，不得因無效視窗尺寸、視窗關閉、裝置遺失（`about:gpucrash`）或跨執行緒生命週期交錯而造成 undefined behavior。
- **信任誰**：`viz_platform` 只接收來自 Browser 進程內 UI 執行緒的原生視窗 handle（`raw-window-handle`）與經過 `viz` 驗證的尺寸／顏色數值；它不直接解讀任何來自不可信 renderer 行程的位元組，且由 `scripts/sanity.py boundary` 禁止 renderer 側依賴。

## 執行緒與生命週期不變式

| | 不變式 | 怎麼守 |
| --- | --- | --- |
| I1 | **不依賴 `winit` 與上層瀏覽器 crate** | `scripts/sanity.py deps` 檢查 `crates/viz_platform/Cargo.toml` 不得依賴 `winit`、`browser`、`renderer`、`dom*`、`shell`、`ui`、`viz` |
| I2 | **視窗 handle 必須活得比 presenter 久** | `PlatformPresenter` 由 `CrGpuMain` 持有，視窗關閉流程（`BrowserWindow::shutdown`）必須先送 `DisplayMsg::Shutdown` 並 join `VizCompositorThread` 與 `CrGpuMain` 釋放 presenter 後，才銷毀平台視窗 |
| I3 | **原生視窗層建立與銷毀遵守平台執行緒歸屬** | 各平台實作於對應模組載明哪些 API 必須於 UI 主執行緒執行、哪些可於 `CrGpuMain` 或 VSync 執行緒呼叫；所有跨執行緒共享的系統物件以參考計數持有並於 Drop 釋放 |
| I4 | **瀏覽器不可信路徑零 panic 紀律** | `crates/viz_platform/src/lib.rs` 打開 `clippy::unwrap_used`、`expect_used`、`indexing_slicing`、`panic`、`unreachable` 警告，所有非平凡數值轉型遵守 `crates/base/README.md` |

## 每一處 `unsafe`

每一處在程式裡都必須有 `// SAFETY:`；新增或修改任何一處 `unsafe` 時，必須同步更新下表。

目前（跨平台底座階段）本 crate 包含 **0 處 `unsafe`**（尚未啟用 `#![allow(unsafe_code)]`，所有程式碼在 workspace 的 `unsafe_code = "deny"` 下編譯）。各平台原生後端實作合入時，將在此表逐條登記對應平台 API、執行緒前提、物件擁有權與 Drop 順序論證。

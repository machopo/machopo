# RFC 0145 的進度：Cross-origin isolation（COEP、`crossOriginIsolated`、`SharedArrayBuffer`）

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-30。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `net` 和 Browser：policy container、COEP 的解析和繼承、子資源和 iframe 的檢查、`credentialless` 拿掉 credentials、dedicated worker 的檢查 | 還沒開始 | |
| 2. 隔離：COOP 的 `same-origin-plus-COEP`、`SiteInfo` 和 `BrowsingInstance` 的隔離維度、process 的鎖、`crossOriginIsolated`、`TimeClamper`、主 thread 的 `Atomics.wait` | 還沒開始 | |
| 3a. rusty_v8 的 fork 綁 per-context 的 callback 和 `InstallConditionalFeatures`、發 release；`bindings` 照 capability 裝 `SharedArrayBuffer` | 還沒開始 | |
| 3b. `SharedArrayBuffer` 在 agent cluster 裡共用 | 還沒開始 | |
| 3c. WPT 的匯入和預期；文件 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

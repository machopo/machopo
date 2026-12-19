# RFC 0249 的進度：Mixed Content 補完、`upgrade-insecure-requests` 與 `block-all-mixed-content`

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-19

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 共用底座與 Mixed Content 補完（含圖片自動升級與 `block-all-mixed-content`） | 還沒開始 | |
| 2. `upgrade-insecure-requests` 完整實作（`UpgradeInsecureNavigationsSet`、跨源 OOPIF 繼承、`<meta>` 與 `Upgrade-Insecure-Requests: 1`） | 還沒開始 | |
| 3. WPT 整目錄納管（`mixed-content/`、`upgrade-insecure-requests/`）與收尾（達成 M2） | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

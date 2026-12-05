# RFC 0159 的進度：V8 低優先權的 foreground task 排在其他工作之後

開始日期：2026-12-05

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 優先權從 rusty_v8 傳到 `base::sequence_manager`；main thread 和 worker 的低優先權 platform task 排在其他到期的 task 之後 | 進行中 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

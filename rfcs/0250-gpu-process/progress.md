# RFC 0250 的進度：GPU process

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

- 開始日期：2026-12-20

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1 GPU process 起得來（沒有平台視窗、client 只有 Browser 這一側的） | 🚧 | |
| 2 renderer 直連 | | |
| 3 macOS 的視窗：交畫面和 VSync | | |
| 4 macOS 的 sandbox | | |
| 5 當掉、卡住、重開；macOS 的預設換過來 | | |
| 6 Linux | | |
| 7 Windows | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

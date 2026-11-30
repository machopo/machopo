# RFC 0143 的進度：`DidFinishLoad` 不綁畫面

<!-- 排程（開始實作）時複製進 RFC 的資料夾。怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-11-30。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. renderer 和 protocol：`DidFinishLoad`、`ReftestWaitEnded` 不綁 frame，`VisualStateReady` 帶 token、`web_tests` 下也答覆，headless 改用 visual state 讀回 | 進行中 | |
| 2. 自動化：`Machopo.waitForLoad`、machopodriver 的 Navigate To、`raster.py`；WPT 的兩個 known intermittent 拿掉；reftest、WPT、情境、量測工具；文件 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

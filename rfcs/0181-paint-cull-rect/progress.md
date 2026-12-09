# RFC 0181 的進度：paint 只記錄看得到的範圍（cull rect）

開始日期：2026-12-09

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 文字真正的 ink 範圍 | 還沒開始 | |
| 2. 盒子的 ink 範圍存在 fragment 上 | 還沒開始 | |
| 3. 照不重新 paint 就不會動的 clip 裁 | 還沒開始 | |
| 4. 使用者捲得動的容器和主 frame 的 viewport | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 文字的 item 的範圍是 glyph 真正畫到的地方；`measureText` 的結果不變 | `text`、`layout`、`paint` 的測試；canvas 的測試和 WPT |
| paint 記錄的每個 item 都在它的 fragment 的 ink 範圍裡 | debug build 的交叉檢查，整套測試 |
| 被使用者捲不動的容器裁掉的盒子不記錄 | `paint` 的測試；Speedometer 的 trace 上每次 paint 新記錄的 item 數 |
| script 捲這種容器之後畫面、hit test 正確 | `renderer` 的測試、reftest、WPT |
| 長的頁面上 paint 的時間不跟著文件的長度走 | 重跑 `details.md` 的「長的頁面」 |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

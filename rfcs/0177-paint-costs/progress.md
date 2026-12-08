# RFC 0177 的進度：paint 這一側的成本：哪些捲動容器成為 layer

開始日期：2026-12-08

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 只有使用者捲得動的容器成為 layer | 進行中 | |
| 2. 分 layer 和 raster invalidation | 第 1 段之後重新取樣再決定 | |
| 3. 記錄 display item | 第 1 段之後重新取樣再決定 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 使用者捲不動的容器不是 layer，捲得動的照舊 | `paint` 的測試 |
| script 捲使用者捲不動的容器，畫面、damage、hit test 跟著變 | `renderer` 的測試、相關目錄的 WPT |
| 區域那一趟和 paint 階段少做了工 | 改之前和之後的 trace；整套 Speedometer 等使用者要求時跑 |

## 做過的檢查

無。

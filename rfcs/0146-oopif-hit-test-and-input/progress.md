# RFC 0146 的進度：OOPIF 跨行程 Hit Test 與指標／捲動分派

- 開始日期：2026-12-01
- 狀態：進行中（Windows 11 x86-64）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. Hit Test 資料管線與 Viz 聚合底座（`paint`、`protocol::viz`、`compositor`、`browser` IO thread `SinkAuth`、`viz`） | 進行中 | — |
| 2. Browser `InputRouter`、非同步 `ASK`、Capture／`MouseLeave`／`CursorManager` 與多 Sink Ack（`protocol`、`dom_api`、`renderer`、`browser`、`shell`） | 未開始 | — |
| 3. 跨行程滾輪分派、Scroll Bubbling、端對端矩陣與文件收尾 | 未開始 | — |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |

## 做過的檢查

（進行中）

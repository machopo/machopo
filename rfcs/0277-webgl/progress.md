# RFC 0277 的進度：網頁上的 WebGL 1 和 2

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-28

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 指令的表和格式，過直接通道到 WebGL 的 thread，問問題和回答 | | |
| 1b `webgl` 這個 crate 和 JS 的介面：`getContext`、`clear`、shader、緩衝區、一個三角形、`getError` | | |
| 1c canvas 自己一層，圖在 Viz 裡上下翻過來，頁面的 frame 等它 | | |
| 1d 量：一批多大、在路上的上限、問一次要多久；照數字決定 | | |
| 1e 情境、fuzz、文件，整段的檢查 | | |
| 2 WebGL 1 | | |
| 3 WebGL 2 和其餘的擴充 | | |
| 4 `OffscreenCanvas` 和 worker | | |
| 5 預設打開 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

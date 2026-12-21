# RFC 0257 的進度：統一 `dom`／`dom_api` 與 `renderer` 的宿主交握介面

開始日期：2026-12-21

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 階段：`dom` 層 `DomSink` 整併與 `teardown_execution_context` 底座 | 進行中 | |
| 第 2 階段：`dom_api` 窄 trait 去重、3 組 Bundle 接線與 `Storage`/`Cookie` 即時推入 | 待辦 | |
| 第 3 階段：清理路徑收斂、Worker `WorkerRuntime`＋RAII Guard 與收尾 | 待辦 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

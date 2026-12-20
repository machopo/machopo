# RFC 0251 的進度：Import Maps

<!-- 怎麼更新見 docs/README.md 的「完成一步時」和「一份 RFC 做完時」。設計理由寫在 README.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-20

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. `dom::ImportMap` 資料模型與 `dom_api::import_map` 純演算法引擎（解析、正規化、UTF-16 排序、合併與查表） | 🚧 | |
| 2. `<script type="importmap">` 管線、SRI／CSP 整合、`HTMLScriptElement.supports("importmap")` 與 `import.meta.resolve()` | 還沒開始 | |
| 3. WPT `import-maps/` 納管、既有 `.ini` 收斂、`about:demo`／情境測試與文件收尾 | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；視窗裡的手動確認；找到的 bug；不穩定的測試；跑過的檢查和測試數字。

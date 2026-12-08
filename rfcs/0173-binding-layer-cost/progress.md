# RFC 0173 的進度：binding 那一層剩下的成本

開始日期：2026-12-08。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. indexed getter 的路：realm 的判斷不經過 V8；callback 自己 | 還沒開始 | |
| 2. 成員的 callback 進出：冷的路搬出去 | 還沒開始 | |
| 3 到 5. overload 的分派、字串快取的回收、constructor 的 dictionary | 第 1、2 段量完再決定 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 行為不變 | `dom_js` 的測試、相關目錄的 WPT；另一個文件的節點第一次從這個 realm 被拿到時 wrapper 的 realm（測試和 mutation test） |
| 每一段有量得到的效益才留 | `bench.py calls` 的指令數；TodoMVC-jQuery 取樣的樣本數 |

## 做過的檢查

開始前的取樣（2026-12-08）在 `details.md`。

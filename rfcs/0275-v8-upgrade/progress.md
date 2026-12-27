# RFC 0275 的進度：V8 升到 16.0，打開它的 sandbox，之後跟著修正走

開始日期：2026-12-27

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 兩個 fork 搬到 16.0（Linux） | 🚧 | |
| 2. machopo 用上它（Linux），第一次量 Speedometer | | |
| 3. release 和三個平台，merge 回 `main` | | |
| 4. 每天的 CI 提醒 V8 舊了 | | |
| 5. 打開 V8 的 sandbox，第二次量 Speedometer | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| V8 是 16.0 分支上最新的修正 | `bindings` 印出的 V8 版本，和 V8 的 repo 的 `branch-heads/16.0` 比 |
| `CVE-2026-85046` 修好了 | V8 的 `regress-crbug-542403045.js` |
| V8 內部的位置變了就編不過 | 改錯一個常數，V8 的 fork 或 `rusty_v8` 編不過 |
| V8 落後時每天的 CI 說得出來 | `ci.py` 的檢查和它的測試 |
| V8 的 heap 被改壞時碰不到外面 | `--sandbox-testing` 的回歸測試和我們自己的 |
| 各自快慢多少 | `bench.py speedometer --against`，數字在 RFC 0012 的 `progress.md` |

## 做過的檢查

# RFC 0194 的進度：不先同步 `../third_party` 就能 build（fork 改成 Cargo 的 git 依賴）

開始日期：2026-12-11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. taffy、vello、wasmtime 改成 git 依賴，加上 `ci.py fork` | 進行中 | |
| 2. rusty_v8 的精簡 crate（`machopo-crate` branch） | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 沒有 `../third_party` 的新 checkout 只要 `cargo run` | CI 的一個 job 不跑 `ci.py third-party` 就 `cargo build`；本機在沒有 `../third_party` 的目錄試一次 |
| 改 fork 的流程 | `ci.py fork <名稱>` 之後改 checkout 裡的一行，machopo 的 build 用到它；`ci.py fork --off` 之後回到釘的 commit |
| 第一次 build 抓的量不比 `ci.py third-party` 多 | 量 `~/.cargo/git` 和 `ci.py third-party` 抓的大小 |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；手動確認；跑過的檢查和測試數字。

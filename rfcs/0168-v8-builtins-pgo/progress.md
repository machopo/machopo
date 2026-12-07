# RFC 0168 的進度：V8 builtins 的 PGO

開始日期：2026-12-07

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 不開 sandbox，套 Google 的 profile | 進行中 | |
| 2. 剩下的一半 builtin | 第 1 段量完再決定 | |
| 3. 其他平台的 prebuilt | 還沒開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| builtin 照 profile 產生 | `mksnapshot` 的警告列出對不上的 builtin，數量記在下面 |
| 行為沒有變 | `cargo test --workspace` 連結新的 V8 |
| JS 一類變快 | `bench.py speedometer` 兩個 V8 輪流量 |

## 做過的檢查

### 開始前（2026-12-07，Linux x86_64）

拿本機已經編好的 `mksnapshot`（pointer compression 開、sandbox 沒開）帶 Google 的 `x64.profile`（V8 15.2.124.1）在警告模式跑一次：905 個 builtin 裡 703 個對得上，202 個對不上；對不上的照 profile 記的執行次數算佔 48.6%（JetStream 的比例）。

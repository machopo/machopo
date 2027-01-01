---
name: machopo-benchmarks
description: >-
  執行或解讀 Speedometer、blink-perf、raster、ipc、calls、census、gc 等效能基準測試，
  或修改 renderer 啟動、`MACHOPO_TRACE`、`base::census`、automation pipe 的 CDP 方法時使用。
---

# 效能基準測試與量測工具保護

量測或解讀數字前，先讀 `docs/benchmarks.md`（工具用法、雜訊控制、判讀方式）與 `docs/performance-gaps.md`（最近一次和 Chrome 的效能差距分析）。

## 量測紀律

- **Speedometer（`bench.py speedometer`）與 `blink-perf` 平常不量，只在使用者明確要求時跑**：RFC 的測試計畫也不排量測。
- 動到 binding 或每次呼叫 DOM 都會走到的路時，該段結束跑一次 `python3 scripts/bench.py calls`（Linux）比對每次呼叫的指令數。
- 改動 process 邊界的傳輸（`ipc`、`protocol` 的送和收、loader 怎麼把 body 交給 renderer）的 RFC，驗收時跑一次 `python3 scripts/bench.py ipc --against <改之前的 commit>`，在同一台機器上和改之前比吞吐量和延遲。
- 比較兩個版本（`--against REV`）時，確保 `REV` 的 `third_party.toml` 和工作目錄一致，且不要共用同一個 `target/` 目錄。
- Windows 上跑 Speedometer 完要先核對 Chrome 的總時間，排除 Chrome 偶發整段變慢的異常（見 `docs/benchmarks.md`）。
- 量到的正式數字記在對應 RFC 的 `progress.md`。

## 量測工具回歸測試（不在 CI 裡，必守）

只要改了下列任一項：
- renderer 的啟動方式（process 或 thread：`browser` 的 `render_process_host`、`shell` 的 `main` 和 `--single-process`）
- `MACHOPO_TRACE` 的 trace（`shell` 和 `bindings` 的 `trace`）
- `base::census`
- automation pipe 的 CDP 方法

就必須跑以下量測工具的單元與整合測試（工具壞掉常交出看起來正常的 0 或少一半記憶體而不會報錯）：

```sh
python3 scripts/bench/speedometer/speedometer_test.py
python3 scripts/bench/blink_perf/blink_perf_test.py
python3 scripts/bench/raster/raster_test.py
python3 scripts/bench/replay_test.py
python3 scripts/bench/census/census_test.py
python3 scripts/bench/ipc/ipc_test.py
python3 scripts/bench/memory/memory_test.py
```

# RFC 0133 的進度：WPT 全量覆蓋率與 Speedometer 監控網站

開始日期：2026-11-29

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：全量 WPT 執行器與資料彙整引擎（`machopo`） | 已完成 | 2026-11-29 |
| 第 2 段：Speedometer 3.1 匯出與偵測（`machopo`） | 已完成 | 2026-11-29 |
| 第 3 段：純靜態主站與監控前端（`machopo.org` ＋ `machopo` 的 `serve`） | 已完成 | 2026-11-29 |
| 第 4 段：發佈管線、GitHub Pages 自動部署與 Steam Machine 排程文件 | 待辦 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `wptrunner_machopo` 新參數（`--no-restart-on-unexpected`、`--no-fail-on-unexpected`、`--reftest-screenshot none`、`--chunk-type hash`）且不改變既有預設 | `python3 scripts/dashboard_test.py`、`python3 scripts/wpt_expectations_test.py` |
| 全量 WPT 彙整引擎（六類狀態、0-subtest 合成單位、`all`/`enrolled` 雙視角、靜態 `.ini` 預期與 OS 條件、大目錄二層切分、300 字元訊息截斷、退步／進步／納管候選偵測、分片續跑檢查、`full-exclude.txt` 理由檢查） | `python3 scripts/dashboard_test.py`、`python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage1.toml` |
| 小目錄端到端實跑（含分片續跑、大量失敗 reftest 不寫入 base64 截圖、`../third_party/wpt` 維持未動） | `python3 scripts/dashboard.py wpt-full dom/lists/ --profile dev --no-build --chunks 2 --processes 4`（接 `--resume`）、`python3 scripts/dashboard.py wpt-full css/css-gaps/ --profile dev --no-build --processes 4` |
| Speedometer 3.1 匯出引擎（官方總分與幾何平均、`median`/`p95`/`min`/`first`、sub-test `sync`/`async`、無效 suite 總分歸 `null`、`machine_id` 硬體隔離、Chrome 基線漂移與退步偵測、`memory_by_process` 匯出） | `python3 scripts/dashboard_test.py`、`python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage2.toml` |
| Linux 上 Chrome for Testing CDP pipe（fd 3/4 支援兩位數 fd）與 `machopo-runs.json` 記錄 `memory_by_process` | `python3 scripts/bench/speedometer/speedometer_test.py`、`python3 scripts/bench/blink_perf/blink_perf_test.py`、`python3 scripts/bench/raster/raster_test.py`、`python3 scripts/bench/census/census_test.py` |
| 全量 8/8 WPT 掃描穩定度（排除 2 支不支援 PAC 測試、`--quiet` 精簡進度輸出、`dirs/` 依 20,000 subtests 切二層 shard） | Steam Machine 實跑 `python3 scripts/dashboard.py wpt-full --no-build --chunks 8 --processes 20 --machine steam-machine`、`python3 scripts/dashboard_test.py` |
| `machopo.org` 純靜態網站（首頁 `/`、`/wpt/` 雙視角與三層下鑽、`/benchmarks/` 互動橫條與展開明細、System/Light/Dark 主題、URL 狀態同步）與 `dashboard.py serve` | `python3 scripts/dashboard_test.py`、`python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage3.toml`、Chrome for Testing 152 與 `machopo` headless 端到端驗證 |

## 做過的檢查

### 第 1 段（2026-11-29，Linux x86-64 SteamOS 3.9.5 ＋ Ubuntu 24.04 `machopo-dev` 容器，AMD NAVI33 RADV）

- **實作細節備註**：上游 `wptcommandline.py` 的 `--reftest-screenshot` parser 只接受 `always`、`fail`、`unexpected`，未開放 `none`；`tests/wpt/wptrunner_machopo/wptrunner_machopo/run.py` 採先傳 `unexpected` 通過 `wptcommandline.check_args`，再將 `kwargs["reftest_screenshot"]` 覆寫為 `"none"` 並跳過 `screenshots.write`，讓 `RefTestImplementation` 不產出任何截圖資料。
- **單元測試**：
  - `python3 scripts/dashboard_test.py`：10 通過 / 0 失敗（涵蓋六種狀態分類、0-subtest 合成單位、300 字元訊息截斷、`full-exclude.txt` 理由檢查、`include.txt` 雙視角、`.ini` 靜態預期與 OS 條件、大目錄二層切分、退步／進步／納管候選與祖先修剪、chunk 續跑驗證、`wptrunner_machopo.run` 預設與新參數接線）。
  - `python3 scripts/wpt_expectations_test.py`：13 通過 / 0 失敗。
- **Mutation test**：`python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage1.toml` — 17 條全數執行、17/17 抓到（含合成單位、OK 含失敗 subtest、300 字元截斷、exclude 理由檢查、shard 邊界 off-by-one、`PASS -> SKIP` 不誤判退步、進步偵測、crash / enrolled / 祖先修剪納管條件、續跑 profile 與 `time_end` 檢查、OS 條件解析，以及 `run.py` 四項新參數接線）。
- **端到端實跑**：
  - `python3 scripts/dashboard.py wpt-full dom/lists/ --profile dev --no-build --chunks 2 --processes 4`：首次自動建好 `target/wptrunner/venv` 與 `MANIFEST.json`，2 片完成（4/5 files、186/189 subtests），產出完整 `history.json` / `latest.json` / `latest.md` / `tree.json` / `diff.json` / `dirs/dom.json` / `wpt-prev-status.json.gz`；接著帶 `--resume` 重跑確認 2/2 分片直接命中續跑快取。
  - `python3 scripts/dashboard.py wpt-full css/css-gaps/ --profile dev --no-build --processes 4`：38.3 秒跑完 582 支測試（含 521 支 FAIL reftest，無重啟瀏覽器，`Enrolled` 精準對上 `include.txt` 裡的 21 支，並揪出 1 個納管候選 `css/css-gaps/agnostic/` 7/7）；驗證 `raw.log` 內 `reftest_screenshots` 為 0 筆、未建立 `screenshots/` 目錄、`../third_party/wpt` 的 `git status --porcelain --ignored` 為空。
  - 既有 `python3 scripts/test.py wpt dom/lists/ --no-build --processes 4`：確認維持原本讀 `.ini` metadata、遇 unexpected 重啟與回傳非零碼的行為未受影響。
- **靜態檢查**：`python3 scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）與 CI Python 測試（`sanity_numerics_test.py`、`ci_patches_test.py`、`mutate_test.py`）全數通過。

### 第 2 段（2026-11-29，Linux x86-64 SteamOS 3.9.5 ＋ Ubuntu 24.04 `machopo-dev` 容器，Chrome for Testing 152.0.7977.82）

- **找到並修正的 Linux bug**：`scripts/bench/common.py` 的 `start_with_pipe` 原本透過 `sh -c 'exec "$0" "$@" 3<&N 4>&M'` 搬動 pipe fd，在 Ubuntu 24.04 上 `/bin/sh` 是 `dash`，對兩位數 fd（`>= 10`）直接報 `Syntax error: Bad fd number`，導致 Linux 上 Chrome 與 machopo 的 CDP pipe 全數啟動失敗。改為 `bash -c` 並經兩個暫存 fd 兩段搬移且關閉原始 fd（同時避開 `to_child == 4` / `from_child == 3` 互蓋），補上高編號 fd（`>= 10`）回歸測試，並更新 `docs/limitations.md` 移除 Linux 的未驗證標記（保留 macOS）。
- **單元測試**：
  - `python3 scripts/dashboard_test.py`：14 通過 / 0 失敗（新增 4 組 Speedometer 3.1 匯出測試：統計函式與硬體正規化、20 suite 官方總分與 `peak_memory_mib`/sub-test 明細、無效 suite 總分歸 `null` 並保留幾何平均、`machine_id` 硬體隔離＋同版 Chrome 基線漂移兩條分支＋跨版 Chrome 不誤報＋suite 退步偵測）。
- **Mutation test**：`python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage2.toml` — 首次跑抓出測試缺口（原本退步測試含 1 個無效 suite 導致只走 `geomean` fallback 分支、漏測 `score_chrome` 主分支），補齊測試案例並拆成兩個 mutant 後 **11/11 全部抓到**。
- **量測工具回歸測試（含真實 Linux Chrome for Testing）**：
  - `python3 scripts/bench/speedometer/speedometer_test.py`：全套 142 通過（4 skipped，皆為 Windows/macOS/perf 專屬測試），`MeasureTests`（含驗證 `machopo-runs.json` 寫入 `memory_by_process`）與 `PipeTests`（含 `>= 10` 高編號 fd 測試）10/10 通過。註：`test_profiles_of_both` 偶見 `profiles.py` 既有的負 `timeDelta` 造成 `whole` 與 `timed + OUTSIDE` 差 0.002 ms（本次未改 `profiles.py`）。
  - `python3 scripts/bench/blink_perf/blink_perf_test.py`：46 通過（1 skipped）。
  - `python3 scripts/bench/raster/raster_test.py`：13 通過。
  - `python3 scripts/bench/census/census_test.py`：5 通過。
- **靜態檢查**：`cargo fmt --check`、`python3 scripts/sanity.py` 全 7 項與全部腳本測試通過。
- **備註**：遵守平常不主動跑 Speedometer 之約定，本段未自動跑正式 20-suite `bench.py speedometer`；後續經使用者明確要求於 Steam Machine 實測首次基線並以 `dashboard.py bench-export --machine steam-machine` 匯出：20/20 suites 有效、Speedometer 3.1 總分 **machopo 17.89 vs Chrome 26.17**（幾何平均倍數 **1.463×**，peak RSS **651.8 MiB**）。

### 全量 8/8 WPT 實跑與第 3 段（2026-11-29，Steam Machine `machopo-dev` ＋ 獨立主站 repo `../machopo.org`）

- **全量 WPT 實跑發現與修正**：
  - 首次試跑 1/8 片揪出兩項問題：(1) 全 WPT 有 2 支測試帶 `pac` 設定（`infrastructure/server/test-pac.html`、`preload/preconnect.html`）使 `machopodriver` 回 `SessionNotCreatedException` 觸發 `CRITICAL Max restarts exceeded`；已加入 `tests/wpt/full-exclude.txt`（附原因註解）。(2) 空 metadata 全量跑時 `mozlog` 的 `mach` stdout 傾印 ~92 MB / 98 萬行失敗明細；已於 `wptrunner_machopo/run.py` 新增 `--quiet` 與 `ProgressHandler` 精簡進度輸出（既有 `test.py wpt` 預設不變），並由 `dashboard.py wpt-full` 啟用。
  - 實跑整套 8/8 片（`release` profile、`--processes 20`）：總耗時 **113.3 分鐘（6,796s）**、RAM 穩定 ~8.4 GiB / 15 GiB、0 CRITICAL；涵蓋 **69,208 檔 / 2,042,912 subtests**，All WPT 通過率 **43.7% subtests / 37.4% files**（Enrolled **81.9% subtests / 73.5% files**），全量僅 1 支 crash（`/css/css-syntax/crashtests/unclosed-open-brackets.html`）並檢出 75 個 `enroll_candidates` 目錄。
  - 另依實測結果於 `shard_records` 補上 `SHARD_SUBTEST_LIMIT = 20000` 條件（讓 `dom/`、`editing/`、`wasm/` 等子測試密集目錄亦切二層 shard），重跑彙整確認 `dom/lists.json`（15 KiB）、`wasm/jsapi.json`（218 KiB）等單檔體積大幅縮小。
- **獨立主站 `../machopo.org` 與 `dashboard.py serve`**：
  - 使用者建立 `git@github.com:machopo/machopo.org.git` 作為專案主站（同步更新本 RFC 的 repo 名稱與乾淨目錄路徑設計），採零建置原生 HTML/CSS/JS/SVG 建置 `site/index.html`、`site/wpt/index.html`、`site/benchmarks/index.html` 與 `site/assets/{style.css,app.js,charts.js,home.js,wpt.js,benchmarks.js}`（全採相對路徑）。
  - 於 `scripts/dashboard.py` 新增 `serve` 子指令（`ThreadingHTTPServer`，將 staging `data/` 掛載於 `/data/`，支援乾淨目錄 302 轉址保留 query、路徑穿越與反斜線防護、`Cache-Control: no-store`）。
- **單元測試與 Mutation test**：
  - `python3 scripts/dashboard_test.py`：19 通過 / 0 失敗（涵蓋第 1–3 段全部邏輯、repo 真實 `full-exclude.txt`、`--quiet`、`subtest_limit` 分片、`serve` 路由／轉址／MIME／路徑穿越防護）。
  - `python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage1.toml`：20/20 抓到。
  - `python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage2.toml`：11/11 抓到。
  - `python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage3.toml`：7/7 抓到（補上 POSIX 字面反斜線檔名測試使反斜線防護 mutant 被抓到）。
- **真實瀏覽器端到端驗證**：
  - **Chrome for Testing 152.0.7977.82**（headless + CDP pipe 連本機 `dashboard.py serve`）：全數通過、零 console/JS 錯誤，涵蓋：(1) 真實 8/8 全量 WPT + Speedometer 3.1 資料（首頁 `/` 摘要卡與深淺色切換、`/wpt/` 5 KPI 卡＋SVG 趨勢圖＋`All WPT / Enrolled` 切換＋URL 同步＋`css/` 大目錄子目錄頁＋`dom/ranges/` 檔案頁＋10,920 subtests 的 `Range-set.html` 分批渲染與「Show more」＋crash 測試檔細節、`/benchmarks/` 20 suites 雙橫條＋展開 `TodoMVC-JavaScript-ES5` sub-test 與 process RSS＋`Sync` 切換與 URL 同步＋`How we measure` 環境欄位）；(2) 空資料夾三頁優雅空狀態；(3) 合成多筆歷史、無效 suite（紅字 `INVALID` 與總分 `N/A`）、>5% Chrome 基線漂移黃色警示與 suite 退步紅色警示。
  - **`target/release/machopo --remote-debugging-pipe --headless`（dogfooding）**：實測以 machopo 自身開啟 `/`、`/wpt/`、`/benchmarks/` 皆正確載入並渲染真實數據（`43.7%`、`69,208`、`17.89`）。
- **靜態檢查**：`python3 scripts/sanity.py` 全 7 項與全部檔案 LF 換行檢查通過。

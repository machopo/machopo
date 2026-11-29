# RFC 0133 的進度：WPT 全量覆蓋率與 Speedometer 監控網站

開始日期：2026-11-29

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：全量 WPT 執行器與資料彙整引擎（`machopo`） | 已完成 | 2026-11-29 |
| 第 2 段：Speedometer 3.1 匯出與偵測（`machopo`） | 待辦 | |
| 第 3 段：純靜態監控網站前端（`machopo-dashboard` ＋ `machopo` 的 `serve`） | 待辦 | |
| 第 4 段：發佈管線、GitHub Pages 自動部署與 Steam Machine 排程文件 | 待辦 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| `wptrunner_machopo` 新參數（`--no-restart-on-unexpected`、`--no-fail-on-unexpected`、`--reftest-screenshot none`、`--chunk-type hash`）且不改變既有預設 | `python3 scripts/dashboard_test.py`、`python3 scripts/wpt_expectations_test.py` |
| 全量 WPT 彙整引擎（六類狀態、0-subtest 合成單位、`all`/`enrolled` 雙視角、靜態 `.ini` 預期與 OS 條件、大目錄二層切分、300 字元訊息截斷、退步／進步／納管候選偵測、分片續跑檢查、`full-exclude.txt` 理由檢查） | `python3 scripts/dashboard_test.py`、`python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage1.toml` |
| 小目錄端到端實跑（含分片續跑、大量失敗 reftest 不寫入 base64 截圖、`../third_party/wpt` 維持未動） | `python3 scripts/dashboard.py wpt-full dom/lists/ --profile dev --no-build --chunks 2 --processes 4`（接 `--resume`）、`python3 scripts/dashboard.py wpt-full css/css-gaps/ --profile dev --no-build --processes 4` |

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

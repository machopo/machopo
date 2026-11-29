# RFC 0133 的細節：WPT 全量覆蓋率與 Speedometer 監控網站

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。

## 現況盤點（2026-11-29）

### WPT 規模與耗時基線

- 上游 WPT（`../third_party/wpt`，`third_party.toml` 釘住的 commit）掃描結果：
  - 約 71,987 個測試相關檔案，分佈於 267 個頂層目錄。
  - 最大頂層目錄：`css/`（約 37,817）、`html/`（約 11,288）、`conformance-checkers/`（約 4,172，非 `testharness`/`reftest`/`crashtest` 類型，`wptrunner` 自動排除）、`referrer-policy/`（約 1,392）、`content-security-policy/`（約 880）、`svg/`（約 851）、`dom/`（約 776）、`mathml/`（約 615）、`fetch/`（約 535）。
- machopo 現行 `tests/wpt/include.txt`：5,245 行（145 個目錄 + 5,100 個檔案），展開約 16,176 個測試檔（約佔全量 22%），對應 `tests/wpt/metadata/` 內 3,588 份 `.ini` 預期檔。
- `.github/workflows/nightly.yml` 現況：在 `ubuntu-24.04`（4 CPU、無 GPU、Mesa `lavapipe` 軟體繪圖，`scripts/test.py` 依 `cpus // 4` 設為 1 process / runner）跑完 `tests/wpt/include.txt` 合計約 70 分鐘（切 4 片平行約 20–25 分鐘）。
- 全量 WPT 耗時推估（關閉 `--restart-on-unexpected` 與 `--reftest-screenshot none` 後）：
  - 若於 GitHub Actions `ubuntu-24.04`（1 process / runner）：正常測試約 4–6 process-hours，加上數千支未實作 API 的非同步測試等到 10s / 60s timeout 約 15–25 process-hours，合計約 20–35 runner-hours（切 16–20 個 shard 約需 1.5–2.5 小時 wall-clock）。
  - 於固定開發機 Steam Machine（AMD Zen 4 多核 + RDNA3 Vulkan GPU，16–32 processes 平行，預設 `release` profile）：預期 1–2 小時內於單機完成全量掃描。

### `kitesurf.dev` 實地檢視紀錄（2026-11-29）

檢視 `https://kitesurf.dev/wpt`（含 `?skipped=1`、目錄頁 `/wpt/d/dom`、單檔頁 `/wpt/t/dom/attributes-are-nodes.html`）與 `https://kitesurf.dev/benchmarks`：

- **架構**：純靜態資料驅動，頁面底部暴露 `latest.json`、`latest.md`、`tree.json`，無動態後端 API；Light/Dark/System 三段主題切換，等寬對齊數字（`tabular-nums`）。
- **WPT 頁**：頂部 `Exclude skipped | Include skipped` 切換；5 張 KPI 卡（`Subtests passing`、`Test files passing`、`Skipped`、`Latest run`、`Change`）；SVG 折線面積圖（實線通過數＋淡灰虛線總數＋hover tooltip）；目錄表（六色堆疊條 `pass/fail/error/timeout/crash/skip`）；目錄下鑽頁含檔案狀態條、即時搜尋、`Expected` 欄；單檔頁含 harness 狀態、耗時、`All / Failing / Passing` 篩選與每條 subtest 訊息。
- **Benchmarks 頁**：頂部 3 張 KPI 對比卡；`Every page` 互動橫條表（多組系統水平長條並排、錯誤以紅字 `error` 顯示、工具列含指標／統計值／篩選／`Options` 彈窗且同步至 URL query、點開列展開明細表）；底部折疊 `How we measure` 與原始資料連結。

## 選項的完整比較

### 執行環境與託管位置

| 選項 | 速度與成本 | 優點 | 缺點 |
| --- | --- | --- | --- |
| GitHub Actions 每週分片（16–20 shards） | Public repo \$0；wall-clock 1.5–2.5 hr | 完全無人值守 | `lavapipe` 單執行緒慢、吃滿 20 concurrent jobs 上限、不能跑準確 Speedometer |
| 固定開發機主動推送至主 repo 的 `dashboard-data` 分支 | Steam Machine 單機 1–2 hr，\$0 | 單 repo 管理 | 會在 `machopo` 主 repo 留下額外資料分支、覆蓋用 Release 與前端程式 |
| 固定開發機主動推送至獨立 repo `machopo-dashboard`（4A ＋ 獨立 repo，採用） | Steam Machine 單機 1–2 hr，\$0 | 主 repo 100% 乾淨；本機發佈無需跨 repo CI PAT；多核＋真實 GPU 快 10–20 倍；同機跑 Speedometer 準確；Public repo 零安全風險；比照 Servo `wpt-dashboard` | 需管理第二個 repo 並透過 `schema_version` 同步資料格式 |
| 固定開發機掛 `self-hosted` runner（4B） | 單機 1–2 hr，\$0 | 可從 GitHub 網頁點觸發 | Public repo 掛載有外部程式碼執行風險；容易在使用機器時搶資源影響 Speedometer |

### 單檔明細與資料容量成長分析

假設每週跑 1 次全量 WPT ＋ 1 次 Speedometer（一年 52 次）：

| 選項 | 1 年後 git 增量 | 5 年後 git 增量 | 下鑽能力 |
| --- | --- | --- | --- |
| 全部 commit 進 git branch | ~1 GB | ~5 GB（暴肥） | 完整三層 |
| 只存目錄樹與檔案狀態（1B） | ~3 MB | ~15 MB | 僅到檔案層級，看不到單條 subtest 失敗訊息 |
| 僅 `history.json` / `latest.json` / `latest.md` 進 `machopo-dashboard` 的 `main`，`tree.json` ＋ `dirs/*.json` ＋ `diff.json` 覆蓋上傳至 `latest` Release（1A，採用） | **< 500 KB**（`history.json` 兩份合計 ~230 KB） | **< 2.5 MB** | 完整三層（最新一次含全部 6 萬檔與每條 subtest 訊息；Release 永遠只佔 1 份 ~5–8 MB，不累積；部署後 Pages 總大小 ~25–35 MB） |

### WPT 資料來源

| 選項 | 優點 | 缺點 |
| --- | --- | --- |
| 雙來源（全量＋`.github/workflows/nightly.yml` 混接，2A） | Enrolled 每天更新 | `lavapipe` 與 Steam Machine GPU 環境不同，同條趨勢線會出現平台差異抖動 |
| 單一來源（全量掃描後由 `tests/wpt/include.txt` 切出雙視角，2B，採用） | 兩種視角保證同 commit、同硬體、口徑一致，架構最單純 | 網站更新頻率跟著開發機全量掃描節奏（日常回歸仍由 `.github/workflows/nightly.yml` 獨立看） |

### 全量 WPT 預設編譯 profile

| 選項 | 優點 | 缺點 |
| --- | --- | --- |
| `ci` profile（P1） | 與 `.github/workflows/nightly.yml` 同設定，可掃出 debug 斷言與快取交叉檢查 panic | 交叉檢查顯著拖慢全量掃描，且會把 debug-only 斷言算成 `CRASH` |
| `release` profile（P2，採用） | 編譯快、執行快、貼近實際發布行為；仍可透過 `--profile perf` 或 `--profile ci` 按需切換 | 全量掃描本身不跑 debug 交叉檢查（由 `.github/workflows/nightly.yml` 守住） |

## JSON Schema 草案

### `data/wpt/history.json`（存於 `machopo-dashboard` 的 `main`）

```json
{
  "schema_version": 1,
  "runs": [
    {
      "id": "2026-11-29T180000Z-d863b56b",
      "timestamp": "2026-11-29T18:00:00Z",
      "machopo_rev": "d863b56b",
      "wpt_rev": "0f195499",
      "machine": "steam-machine",
      "profile": "release",
      "duration_s": 4200,
      "all": {
        "files": { "pass": 0, "fail": 0, "error": 0, "timeout": 0, "crash": 0, "skip": 0, "total": 0 },
        "subtests": { "pass": 0, "fail": 0, "error": 0, "timeout": 0, "crash": 0, "skip": 0, "total": 0 }
      },
      "enrolled": {
        "files": { "pass": 0, "fail": 0, "error": 0, "timeout": 0, "crash": 0, "skip": 0, "total": 0 },
        "subtests": { "pass": 0, "fail": 0, "error": 0, "timeout": 0, "crash": 0, "skip": 0, "total": 0 }
      }
    }
  ]
}
```

### `data/wpt/dirs/<shard>.json`（存於 `machopo-dashboard` 的 `latest` Release）

狀態代碼對照：`0 = PASS`, `1 = FAIL`, `2 = ERROR`, `3 = TIMEOUT`, `4 = CRASH`, `5 = SKIP`, `6 = NOTRUN`。

```json
{
  "schema_version": 1,
  "run_id": "2026-11-29T180000Z-d863b56b",
  "shard": "dom",
  "files": [
    {
      "id": "/dom/attributes-are-nodes.html",
      "type": "testharness",
      "status": 1,
      "duration_ms": 120,
      "enrolled": true,
      "expected": "expected",
      "subtests_pass": 3,
      "subtests_total": 4,
      "subtests": [
        ["Attr inherits from Node", 0],
        ["Legacy behavior", 1, "assert_equals: expected true but got false"]
      ]
    }
  ]
}
```

### `data/benchmarks/history.json` 與 `latest.json`（存於 `machopo-dashboard` 的 `main`）

```json
{
  "schema_version": 1,
  "machines": {
    "steam-machine": {
      "label": "Steam Machine (SteamOS)",
      "os": "Linux",
      "cpu": "AMD Custom Zen 4",
      "gpu": "AMD RDNA3 (Vulkan)"
    }
  },
  "runs": [
    {
      "id": "2026-11-29T200000Z-d863b56b",
      "timestamp": "2026-11-29T20:00:00Z",
      "machine_id": "steam-machine",
      "machopo_rev": "d863b56b",
      "profile": "perf",
      "chrome_version": "152.0.7977.82",
      "iterations": 10,
      "valid_suites": 20,
      "total_suites": 20,
      "score_machopo": 0.0,
      "score_chrome": 0.0,
      "ratio_geomean": 0.0,
      "chrome_baseline_drift": false,
      "peak_memory_mib": null,
      "suites": {
        "TodoMVC-React-Complex-DOM": {
          "valid": true,
          "machopo_median_ms": 0.0,
          "machopo_p95_ms": 0.0,
          "machopo_min_ms": 0.0,
          "machopo_first_ms": 0.0,
          "chrome_median_ms": 0.0,
          "chrome_p95_ms": 0.0,
          "ratio": 0.0
        }
      }
    }
  ]
}
```

`latest.json` 另於每個 `machine_id` 的最新一筆下附上 `tests` 陣列（每個 sub-test 的 `machopo_sync_ms`、`machopo_async_ms`、`chrome_sync_ms`、`chrome_async_ms`）與完整 `environment` 說明供 `How we measure` 顯示。

## 參考資料

- `https://kitesurf.dev/wpt` 與 `https://kitesurf.dev/benchmarks`（2026-11-29 檢視）
- `https://wpt.servo.org/`（Servo 靜態 WPT 監控儀表板與獨立 `servo/wpt-dashboard` repo）
- `https://wpt.fyi/`（跨瀏覽器 WPT 公開結果與 `wptreport.json` 格式）
- `scripts/test.py`、`tests/wpt/wptrunner_machopo/wptrunner_machopo/run.py`、`scripts/bench/speedometer/speedometer.py`、`scripts/features.py`

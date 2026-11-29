# RFC 0133：WPT 全量覆蓋率與 Speedometer 監控網站

- 開始日期：2026-11-29
- 狀態：🚧 已排程：2026-11-29
- 細節：`details.md`

## 摘要

machopo 目前的 WPT 測試由 `tests/wpt/include.txt` 納管部分子集並透過 `.github/workflows/nightly.yml` 每日守回歸，但無法得知整個上游 WPT（`../third_party/wpt`）的真實覆蓋率與長期演進；Speedometer 3.1 的量測結果也僅散落於各 RFC 的 `progress.md`，缺乏持續追蹤的趨勢介面。本 RFC 規劃一套零後端、純靜態的監控網站與資料管線（介面與互動參考 `https://kitesurf.dev/wpt` 與 `https://kitesurf.dev/benchmarks`）：

- **全量 WPT 覆蓋率與回歸解耦**：保留現有 `tests/wpt/include.txt`、`tests/wpt/metadata/` 與 `.github/workflows/nightly.yml` 的日常回歸定位不變；在 `machopo` 新增全量 WPT 執行與彙整工具，在固定開發機（Steam Machine，x86-64 SteamOS + RDNA3 Vulkan GPU）預設以 `release` profile 跑完整個上游 WPT（`testharness`、`reftest`、`crashtest`，維持標準逾時），一次產出「`All WPT` 全量真實覆蓋率」與「`Enrolled (include.txt)` 已納管子集」雙視角，並自動偵測退步（regressions）、新通過項目與「高通過率但尚未納管的目錄」。
- **Speedometer 3.1 效能追蹤**：直接消費 `python3 scripts/bench.py speedometer` 已產出的 `machopo-runs.json` 與 `chrome-runs.json`，自 Steam Machine 首次量測建立乾淨基線，依機器環境分組繪製總分與 `machopo / Chrome` 比值趨勢、各 suite 雙色橫條比較與展開後各 sub-test 明細，並偵測效能退步與 Chrome 基線漂移。
- **獨立主站 repo 託管網站與數據，且不膨脹 git 歷史**：網站前端（純靜態 HTML/CSS/原生 JS，零建置）、歷史數據、GitHub Release 與 GitHub Pages 部署全部獨立在專案主站 repo（`machopo.org`，`git@github.com:machopo/machopo.org.git`），`machopo` 主 repo 零前端檔案、零額外分支與零假 Release。`machopo.org` 的 `main` 只存 `site/`（官網首頁 `/`、`/wpt/`、`/benchmarks/`）與極輕量的累積歷史與摘要 JSON（`data/`，每年增量不到 500 KB）；最新一次的全量 WPT 目錄樹、檔案與 subtest 錯誤明細打包覆蓋上傳至該 repo 的固定 Release tag `latest`（永遠只保留最新一份，不進 git 歷史），由極輕量的 GitHub Actions workflow 組裝並部署至 GitHub Pages。

## 動機

- **日常回歸集只反映局部**：截至 2026-11-29，上游 `../third_party/wpt` 約有 71,987 個檔案（267 個頂層目錄），而 `tests/wpt/include.txt` 涵蓋 5,245 行（約 16,176 個測試檔，約佔全量 22%）。開發與每日 CI 刻意不跑全量（在 GitHub Actions 4 CPU `lavapipe` 環境下跑全量耗時 20–35 runner-hours），因此目前看不到未納管目錄的真實通過率，也難以量化整體 Web Platform 覆蓋率進展。
- **效能歷史缺乏視覺化與退步警戒**：`python3 scripts/bench.py speedometer` 已產出完整的逐 suite / 逐 sub-test JSON，但只能在本機看單次 `measure.md`，難以觀察跨月趨勢或單一 suite 的長期變化。
- **固定硬體環境就緒**：Steam Machine（AMD Zen 4 x86-64 + RDNA3 GPU + SteamOS，搭配 Ubuntu 24.04 `distrobox`）可直接沿用現成 `linux-x86_64` 的 V8 prebuilt 與 `linux64` Chrome for Testing，具備穩定插電、桌機散熱與真實 Vulkan GPU，能以 16–32 processes 在約 1–2 小時內跑完 100% WPT，並在同一台機器上產出可比較的 Speedometer 3.1 數據。

**目標**

- 新增獨立的全量 WPT 執行與彙整管線，不影響既有 `python3 scripts/test.py wpt`、`tests/wpt/include.txt`、`tests/wpt/metadata/` 與 `.github/workflows/nightly.yml` 的工作流程。
- 於獨立主站 repo `machopo.org` 建立純靜態網站（首頁 `/` 與監控頁 `/wpt/`、`/benchmarks/`），提供 WPT 頁面（對標 `kitesurf.dev/wpt`：雙視角切換、5 張 KPI 卡、subtests 歷史折線面積圖、退步與納管推薦偵測、267 目錄 → 子目錄與檔案 → 單檔每條 subtest 失敗訊息三層下鑽）與 Benchmarks 頁面（對標 `kitesurf.dev/benchmarks`：Speedometer 3.1 KPI 卡、依機器分組之歷史趨勢圖、`Every suite` 互動雙色橫條比較與展開 sub-test 明細、折疊 `How we measure`）。
- 發佈機制兼顧「主 repo 零污染」、「完整單條 subtest 錯誤下鑽」與「獨立 repo 歷史不膨脹」，且本機與公開 GitHub Pages 使用完全同一套靜態檔案。
- 驗證 Linux 上 `python3 scripts/bench.py speedometer` 對 Chrome 的 CDP pipe（解決已知未驗證項目）。

**不在範圍內**

- **修改 `../third_party/wpt` 或上傳資料到 `wpt.fyi`**：`../third_party/wpt` 維持唯讀；對接 `wpt.fyi` 留作見「之後的可能」。
- **以全量 WPT 作為 PR / merge gate 或為未實作測試維護 `.ini`**：全量 WPT 僅供覆蓋率量測與變化偵測；回歸防守仍由 `tests/wpt/include.txt` 與 `tests/wpt/metadata/` 負責。
- **後端伺服器、資料庫或前端建置框架（Node/npm）**：網站採純靜態 HTML/CSS/原生 ES Module JS，零外部建置依賴。
- **`blink-perf`、`raster`、`gc` 的網頁分頁**：第一版 Benchmarks 頁面專注 Speedometer 3.1，介面預留頂部 suite 分頁結構供後續擴充。
- **匯入過往 RFC `progress.md` 的舊機器 Speedometer 紀錄**：舊紀錄分散於不同硬體且缺少 sub-test 與完整環境欄位，從 Steam Machine 首次標準量測建立乾淨基線（見「已決定的事項」第 7 條）。
- **在固定開發機掛載 GitHub Actions `self-hosted` runner**：基於 Public repo 安全性與排程資源隔離考量，改採本機主動發佈（見「已決定的事項」第 4 條）。

要解決的 `docs/limitations.md` 的限制：

- `docs/limitations.md` 的「平台和建置」裡關於 `python3 scripts/bench.py speedometer` 控制 Chrome 的 pipe 只在 Windows 11 跑過、Linux 上尚未驗證的部分（在 Steam Machine 的 Linux 環境驗證完畢後，把「Linux」自未驗證清單移除）。

## 設計概要

### 兩個 repo 的分工

- **`machopo`（主 repo）**：只放與瀏覽器原始碼、WPT 測試清單及量測工具耦合的程式（`tests/wpt/wptrunner_machopo/wptrunner_machopo/run.py` 新參數、置於 `scripts/` 下的 `dashboard.py` 與對應測試）。主 repo 不存放前端 HTML/JS、資料分支或覆蓋用 Release。
- **`machopo.org`（獨立公開主站 repo，本機預設放旁邊 `../machopo.org`）**：放純靜態主站與監控前端（`site/`：`index.html`、`wpt/index.html`、`benchmarks/index.html`、`assets/`）、極輕量歷史與摘要 JSON（`data/`，直接置於該 repo 的 `main`）、覆蓋式 Release `latest`（存放本次全量明細壓縮包）與 GitHub Pages 部署 workflow（`.github/workflows/deploy.yml`）。

### 開發者在 Steam Machine（或一般開發機）的使用方式

1. **跑全量 WPT 覆蓋率並彙整**（預設 `release` profile，支援斷點續跑與分片）：
   ```sh
   python3 scripts/dashboard.py wpt-full
   ```
   執行結束後自動將原始 `wptreport.json` 轉成精簡網站資料（寫於 `target/dashboard/staging/`）並印出本次變化摘要（subtests 增減、退步檔案數、新通過檔案數、高通過率未納管目錄候選）。需要改用其他 profile 時可帶 `--profile perf` 或 `--profile ci`。
2. **匯出最新一次 Speedometer 3.1 結果**（沿用既有量測指令，平常仍依約定僅在需要時執行）：
   ```sh
   python3 scripts/bench.py speedometer
   python3 scripts/dashboard.py bench-export --machine steam-machine
   ```
3. **本機預覽與發佈至獨立主站 repo**：
   ```sh
   python3 scripts/dashboard.py serve --dashboard-repo ../machopo.org
   python3 scripts/dashboard.py publish --dashboard-repo ../machopo.org
   ```
   （路徑亦可透過環境變數 `MACHOPO_DASHBOARD_REPO` 指定，預設為 `../machopo.org`。）`publish` 推送後，`machopo.org` 的 GitHub Actions 在約 20 秒內把最新版網站部署到 GitHub Pages；若要定時自動跑，可在 Steam Machine 啟用附帶的 `systemd --user` timer 範本。

### 網站使用者看到的畫面

- **共用版頭與頁尾**：極簡技術風格、支援 `System / Light / Dark` 主題切換、等寬數字（`tabular-nums`）；導覽列切換 `machopo` 首頁（`/`）、`Web Platform Tests`（`/wpt/`）與 `Benchmarks`（`/benchmarks/`）；頁尾顯示資料產出時間、machopo commit、WPT commit 與原始資料連結（`latest.json`、`latest.md`、`tree.json`）。
- **主站首頁（`/`，`site/index.html`）**：簡潔的專案介紹與架構入口，並直接讀取 `data/` 呈現最新 WPT 覆蓋率與 Speedometer 3.1 兩張即時摘要卡，點擊直達 `/wpt/` 與 `/benchmarks/`。
- **WPT 頁面（`/wpt/`，`site/wpt/index.html`）**：
  - 頂部 `All WPT | Enrolled (include.txt)` 切換（寫入 URL query 可分享）。
  - 5 張 KPI 卡：`Subtests passing`、`Test files passing`、`Not enrolled / Skipped`、`Latest run`、`Change`。
  - 變化偵測面板：折疊列出本次 **Regressions**（紅）、**Newly passing**（綠）、**Enroll candidates**（未納管且通過率達門檻的目錄，點入即可檢視）。
  - `Subtests passing over time` SVG 折線面積圖（橘色通過數＋淡灰虛線總數，hover 顯示時間、commit 連結、百分比與 delta）。
  - 三層下鑽（皆以 URL query 驅動，相容 GitHub Pages 且可分享連結）：頂層目錄表（267 目錄，6 色堆疊條 `pass / fail / error / timeout / crash / skip`，可排序與搜尋）→ 目錄頁（檔案狀態分佈條＋即時搜尋檔案表，標註狀態與 `Expected / Unexpected / Unenrolled`）→ 單檔頁（harness 狀態、耗時、上游 WPT 原始碼連結、`All / Failing / Passing` 篩選與每條 subtest 斷言訊息）。
- **Benchmarks 頁面（`/benchmarks/`，`site/benchmarks/index.html`）**：
  - 頂部預留 benchmark 類別分頁（先啟用 `Speedometer 3.1`）與機器選擇器（依 `machine_id` 分開，不混雜不同硬體分數）。
  - 3 張 KPI 卡：Speedometer 3.1 總分（machopo vs Chrome）、`machopo / Chrome` 幾何平均倍數、有效 suite 數（外加可選峰值記憶體）。
  - 歷史趨勢 SVG 折線圖（總分與倍數切換，偵測 Chrome 基線漂移並提示）。
  - `Every suite` 互動橫條列表（工具列切換 `Total / Sync / Async / First iteration`、統計值 `Median / p95 / Min`、排序、篩選與 `Options` 彈窗，狀態寫入 URL query；點開任意 suite 列即展開其所有 sub-test 的 sync / async 對比表）。
  - 底部折疊 `How we measure` 說明硬體、profile、iterations、DOM summary 驗證與分數公式。

## 詳細設計

### 1. `wptrunner_machopo` 擴充（解除全量 WPT 的四個瓶頸）

既有的 `tests/wpt/wptrunner_machopo/wptrunner_machopo/run.py` 針對 `include.txt` 回歸測試設計，若直接跑全量 6 萬支測試會踩到四個問題，因此新增對應命令列選項（預設值維持現狀，完全不影響 `python3 scripts/test.py wpt`）：

1. **`--no-restart-on-unexpected` 與 `--no-fail-on-unexpected`**：全量模式不套用 `.ini`，若不關閉 `restart-on-unexpected`，數萬個未實作 API 的 `FAIL` 都會觸發重啟 `machopodriver` + `machopo`（耗掉數小時）。開啟後僅在真正的 `CRASH` / driver 無回應時重啟，且不以非零結束碼中斷彙整。
2. **`--reftest-screenshot {fail,unexpected,none}`**（預設 `fail`）：全量模式設為 `none`，避免上萬支失敗 reftest 把 base64 截圖塞進 `raw.log` 撐爆數 GB 磁碟與 I/O（上游 `wptcommandline` 的 parser 只收 `always`/`fail`/`unexpected`，因此 `run.py` 在 `check_args` 後直接覆寫 `kwargs["reftest_screenshot"] = "none"` 並跳過 `screenshots.write`）。
3. **`--chunk-type {dir_hash,hash}`**（預設 `dir_hash`）：全量分片改用 `hash` 逐測試打散，避免 `css/` 佔半數檔案導致分片極度不均。
4. **忽略既有 metadata**：全量模式傳入空白暫存目錄給 `--metadata`，並可選擇透過 `--exclude` 套用極小的排除清單（置於 `tests/wpt/` 下的 `full-exclude.txt`，只收錄經實測會造成無限卡死或 OOM 且 timeout 殺不掉的測試，每條必填 `#` 理由）。

`checkout_untouched()` 檢查照舊保留，確保 `../third_party/wpt` 絕不被寫入。

### 2. 全量 WPT 執行與可續跑分片（`dashboard.py wpt-full`）

- 單機跑 6 萬支測試約需 1–2 小時；為避免中途失敗前功盡棄，`wpt-full` 預設將全量切成 `--chunks N`（例如預設 8 片，每片 10–15 分鐘），依序在同台機器執行並將每片 `wptreport.json` 存至 `target/dashboard/wpt-full/chunks/<I>-of-<N>.json`（附帶 `suite_end` 完成標記）。
- 支援 `--resume`（跳過已完整結束的分片，只補跑未完成片）與 `--chunk I/N`（供未來多機或 CI 平行分片沿用同一套工具）。
- 預設使用 `--profile release`（見「已決定的事項」第 5 條：關閉 debug-only 交叉檢查以兼顧編譯與執行速度，避免把 debug 斷言算成 `CRASH`），並維持標準逾時 `--timeout-multiplier 1`（見「已決定的事項」第 6 條）；同時開放 `--profile perf` / `--profile ci` 與 `--processes` 切換，所選 profile 記錄於產出 JSON 的 metadata。

### 3. WPT 資料彙整與變化偵測（`dashboard.py wpt-aggregate`）

輸入：全量跑完的一或多份 `wptreport.json`、`target/wptrunner/MANIFEST.json`、`tests/wpt/include.txt`、`tests/wpt/metadata/`，以及前一次 run 的精簡檔案狀態索引（`wpt-prev-status.json.gz`，本機留存或自 `machopo.org` 的 `latest` Release 下載）。

**結果歸類口徑**：
- 檔案狀態分成六類：`pass`（`OK` 且全部 subtests `PASS`，或 reftest/crashtest `PASS`）、`fail`、`error`、`timeout`、`crash`、`skip`（含 `full-exclude.txt` 排除或 `MANIFEST.json` 有列但未執行的測試，確保總分母不漏算）。
- Subtest 計數：有 subtests 的 `testharness` 測試逐條計入；無 subtests 的測試（`reftest`、`crashtest`、或在產出 subtests 前即 harness `ERROR`/`TIMEOUT`/`CRASH` 的測試）以 1 個合成單位計入對應分類，避免整檔崩潰或逾時在 subtest 通過率上隱形。
- 雙視角標記：每支測試依 `tests/wpt/include.txt` 標記 `enrolled`（複用 `scripts/test.py` 的路徑／URL 對應邏輯），並讀 `tests/wpt/metadata/` 標記靜態預期結果（`expected` / `unexpected` / `disabled`），一次全量跑完同時產出 `all` 與 `enrolled` 兩組完整統計。

**輸出檔案與防 git 暴肥切分**（皆存放於獨立主站 repo `machopo.org`）：

| 產物 | 存放位置（`machopo.org`） | 預估大小 | 用途 |
| --- | --- | --- | --- |
| `data/wpt/history.json` | `main`（累積歷史） | ~1.5 KB / run | 時間趨勢圖（`all` 與 `enrolled` 雙系列、commit、時間、delta） |
| `data/wpt/latest.json` | `main`（覆蓋最新） | ~25 KB | 頂部 5 KPI、267 頂層目錄摘要、偵測摘要（前 50 筆退步／進步／納管候選） |
| `data/wpt/latest.md` | `main`（覆蓋最新） | ~10 KB | 人讀版摘要（終端機與原始資料連結共用） |
| `data/wpt/tree.json` | `latest` Release 壓縮包（不進 git） | 壓縮後 ~80 KB | 完整目錄樹（約 3,000 個子目錄的 `all`/`enrolled` 統計），免額外請求即可下鑽所有資料夾 |
| `data/wpt/dirs/<shard>.json` | `latest` Release 壓縮包（不進 git） | 壓縮後 ~4–8 MB | 各目錄底下的檔案清單與單條 subtest 狀態／錯誤訊息（截斷至 300 字元；超過 1,000 檔或超過 20,000 subtests 的大目錄按第二層切分，避免瀏覽子目錄時下載超大單檔） |
| `data/wpt/diff.json` | `latest` Release 壓縮包（不進 git） | 壓縮後 < 200 KB | 相較前一次全量 run 的完整退步、新通過、納管推薦清單 |
| `wpt-prev-status.json.gz` | `latest` Release（供下次 diff 用） | ~1 MB | 每支測試的 `(status, subtests_pass, subtests_total)` 精簡索引 |

因 `tree.json` 與 `dirs/*.json` 均置於覆蓋式 Release 而不入 git，即使每週發佈一次，`machopo.org` 的 git 歷史每年成長量不到 500 KB。

**自動偵測規則**：
- **Regressions**：上次 `pass`、本次變為 `fail / error / timeout / crash` 的檔案，或同一檔案通過 subtest 數下降。
- **Improvements**：上次非 `pass`、本次變為 `pass` 的檔案，或通過 subtest 數上升。
- **Enroll candidates**：不在 `tests/wpt/include.txt` 中、至少含 5 支測試且檔案通過率 ≥ 70%（或 subtest 通過率 ≥ 80%）且無 `crash` 的目錄。

### 4. Speedometer 3.1 匯出與偵測（`dashboard.py bench-export`）

輸入：`target/bench/speedometer/machopo-runs.json` 與 `chrome-runs.json`（由 `python3 scripts/bench.py speedometer` 產出）。

- **指標計算**：
  - 每個 suite 取所有有效 iteration 的 `total` 樣本計算 `median`、`p95`、`min`、`first_iteration`；同時對每個 sub-test 計算 `sync` 與 `async` 的中位數。
  - Speedometer 3.1 總分採官方幾何平均換算（當 20 個 default suites 全數有效時為 `1000 / geomean(suite_medians)`；若有 suite 無效則總分標為 `null` 並僅對有效子集計算 `machopo / Chrome` 幾何平均倍數，在介面明示）。
  - 硬體隔離：依 `--machine`（未指定時由 `os + cpu + gpu` 正規化產生 `machine_id`）分組，歷史趨勢與退步偵測只在同一 `machine_id` 內比較。
- **異常偵測**：
  - 同機器同 Chrome 版本下，若 Chrome 總分或幾何平均相較前次漂移超過 5%，在該筆紀錄加上 `chrome_baseline_drift` 警示（落實 `docs/benchmarks.md` 記錄的雜訊規則）。
  - 若單一 suite 的 machopo 中位數或 `machopo / Chrome` 倍數較前次惡化超過 5%，標為 regression。
- **輸出檔案**（體積極小，全部進 `machopo.org` 的 `main`）：`data/benchmarks/history.json`（每筆 ~3 KB）、`data/benchmarks/latest.json`（依 `machine_id` 收錄最新完整 suite 與 sub-test 明細）、`data/benchmarks/latest.md`。
- **可選增強**：在 `scripts/bench/speedometer/speedometer.py` 的一般量測模式順帶記下 Browser 與 Renderer process 的 peak RSS（沿用 `--against` 已有函式），寫入可選欄位 `peak_memory_mib` 供網頁顯示。

### 5. 獨立主站 repo（`machopo.org`）前端與部署管線

- **零建置架構**：`machopo.org` 下的 `site/` 放置 `index.html`（主站首頁與 WPT/Benchmarks 即時摘要）、`wpt/index.html`、`benchmarks/index.html` 與共用資源 `assets/{style.css,app.js,charts.js,wpt.js,benchmarks.js}`（純原生 HTML/CSS/JS/SVG，不依賴 npm / CDN，全部使用相對路徑同時相容自訂網域 `machopo.org`、GitHub Pages 子路徑與本機 `serve`）。
- **URL 路由**：乾淨目錄路徑加 query string（如 `/wpt/?scope=all&dir=dom`、`/wpt/?test=/dom/attributes-are-nodes.html`、`/benchmarks/?metric=total&stat=median&sort=ratio`），天然相容 GitHub Pages 靜態託管與 `python3 scripts/dashboard.py serve` 本機預覽，網址可直接分享。
- **發佈流程（`dashboard.py publish` + `machopo.org` 的 `.github/workflows/deploy.yml`）**：
  1. 本機 `publish` 檢查 `--dashboard-repo`（預設 `../machopo.org`）位於乾淨的 `main` 分支，先 `git pull --rebase`（避免與手動更新官網首頁衝突），合併本次追加的 `history.json` 與更新後的 `latest.json` / `latest.md` 寫入 `data/`，只 stage `data/` 後 commit 並 `git push origin main`。
  2. 透過 `gh release upload latest wpt-details-latest.tar.gz wpt-prev-status.json.gz --clobber`（指定 `machopo/machopo.org` repo；若無 `latest` tag 則先建 prerelease）覆蓋上傳本次明細包，不進入 git 歷史。
  3. `machopo.org` 自己的 `.github/workflows/deploy.yml` 在 `main` 推送或手動 `workflow_dispatch` 時觸發，將 `site/`、`data/` 與 `latest` Release 解壓後的 `tree.json` / `dirs/` / `diff.json` 合併為 `_site/`，呼叫 `actions/upload-pages-artifact` 與 `actions/deploy-pages` 部署（耗時約 20 秒，僅使用 `pages: write` / `id-token: write` 權限，不需跨 repo PAT）。
- **Steam Machine 執行環境**：於 SteamOS 內建 `distrobox` 建立 Ubuntu 24.04 容器（與 CI 同 OS、避開 SteamOS 唯讀 rootfs、直通 RDNA3 Vulkan GPU），附帶 `systemd --user` unit/timer 範本於 `machopo.org` 的 `README.md`，可設為每週或每日夜間閒置自動跑全量 WPT 並發佈（`Persistent=true`）。

### 測試

- **Python 單元測試**（不依賴實際跑 6 萬支 WPT 或 Speedometer）：
  - `wpt-aggregate` 測試：以合成 `wptreport.json`、`MANIFEST.json`、`include.txt`、`metadata/*.ini` 與前一次狀態，驗證六種 outcome 分類、0-subtest 合成單位、`all`/`enrolled` 雙視角、大目錄二層切分、300 字元訊息截斷、退步／進步／納管候選偵測。
  - `bench-export` 測試：以合成 `machopo-runs.json` / `chrome-runs.json`，驗證 Speedometer 3.1 總分、各統計值（median/p95/min/first）、sub-test 明細、無效 suite 處理、`machine_id` 分組隔離、Chrome 基線漂移與退步警示。
  - `publish` 測試：以本機 bare git repo 與模擬 release 上傳端驗證獨立 repo 的 `data/` 合併、commit、push 冪等性與主 repo 零變動。
  - `wptrunner_machopo` 參數測試：驗證新參數的預設值不改變現有 `python3 scripts/test.py wpt` 的行為，並實際對單一小目錄跑一次 `wpt-full` 確認產物完整且 `../third_party/wpt` 維持未變動。
- **Mutation test**：針對新寫的彙整、偵測與分數換算核心邏輯建立 TOML spec 並執行 `python3 scripts/test.py mutate`。
- **前端驗證**：以本機 `dashboard.py serve` 載入合成與真實全量資料，用瀏覽器驗證首頁 `/`、`/wpt/` 三層下鑽、`/benchmarks/` 橫條／展開／URL 狀態同步與 Light/Dark 主題；`python3 scripts/sanity.py docs` 與 `.github/workflows/ci.yml` 全數通過。
- **Linux Speedometer 驗證**：實作第 2 段後由使用者在 Steam Machine 上執行一次 `python3 scripts/bench.py speedometer`（遵守平常不主動跑 Speedometer 之約定），驗證 Linux Chrome CDP pipe 與匯出流程。

### 分階段

分成四個獨立可驗收並可先行 merge 回 `main` 的階段：

1. **第 1 段：全量 WPT 執行器與資料彙整引擎（`machopo`）**
   - 擴充 `tests/wpt/wptrunner_machopo/wptrunner_machopo/run.py` 新參數（維持既有預設）。
   - 新增 `dashboard.py`（置於 `scripts/` 下）的 `wpt-full`（含可續跑分片與 `full-exclude.txt`）與 `wpt-aggregate`（完整 JSON 產出＋雙視角＋退步與納管推薦偵測）。
   - 單元測試、mutation test、小目錄實跑驗證。
2. **第 2 段：Speedometer 3.1 匯出與偵測（`machopo`）**
   - 新增 `dashboard.py` 的 `bench-export`（含 `machine_id` 分組、總分／統計值、退步與 Chrome 基線漂移偵測），視需要補記一般量測之 peak memory。
   - 單元測試、mutation test；由使用者於 Steam Machine 驗證 Linux Chrome pipe 與匯出。
3. **第 3 段：純靜態主站與監控前端（`machopo.org` ＋ `machopo` 的 `serve`）**
   - 在獨立主站 repo `machopo.org` 建立 `site/` 零建置靜態網站（首頁 `index.html`、`/wpt/` 三層下鑽與雙視角、`/benchmarks/` 趨勢圖與互動橫條、Light/Dark 主題、URL 狀態同步），並在 `dashboard.py` 新增 `serve` 供本機載入 `site/` 與暫存資料即時預覽。
   - 瀏覽器端到端互動檢查（空資料、錯誤項目、大目錄、深淺色主題）。
4. **第 4 段：發佈管線、GitHub Pages 自動部署與 Steam Machine 排程文件（兩 repo 串接）**
   - 在 `dashboard.py` 新增 `publish`（推輕量 JSON 到 `machopo.org` 的 `main`，覆蓋上傳明細壓縮包到其 `latest` Release）。
   - 在 `machopo.org` 補上 `.github/workflows/deploy.yml` 與 `README.md`（含 Steam Machine `distrobox` 與 `systemd --user` 排程指南），在 `machopo` 更新 `docs/testing.md` 與 `docs/limitations.md`。
   - 發佈測試與首次實際上線 GitHub Pages 驗收。

## 缺點

- **需管理第二個 repo（`machopo.org`）**：修改資料 JSON schema 時，工具端（`machopo`）與前端讀取端（`machopo.org`）分屬兩個 repo，需透過 `schema_version` 保持相容並同步更新。
- **全量 WPT 在固定開發機需耗時 1–2 小時**：即使開 16–32 processes，大量未實作 API 的 `timeout=long`（60 秒）測試仍會拉長總耗時；少數無法被 timeout 乾淨結束的測試需人工補進 `full-exclude.txt`。
- **目錄樹、單檔與 subtest 錯誤明細僅保留最新一次**：歷史上僅保留整體與頂層統計趨勢，無法在網頁回查三個月前某一支檔案的個別斷言文字（以換取獨立 repo git 歷史每年不到 500 KB）。
- **預設 `release` profile 不開 debug 交叉檢查**：全量 WPT 追求真實覆蓋率與執行速度，不承擔抓快取交叉檢查 panic 的責任（該職責維持由 `.github/workflows/nightly.yml` 的 `ci` profile 負責）。
- **Speedometer 仍依賴固定硬體手動或排程跑**：SteamOS 更新、驅動升級或背景程式仍可能影響分數，需靠 `How we measure` 記錄的環境欄位與 Chrome 基線漂移偵測把關。

## 理由和其他做法

完整選項比較見 `details.md` 的「選項的完整比較」。不做的話，專案只能看到 `tests/wpt/include.txt`（約 22% WPT）的局部回歸結果，無法掌握真實全量 WPT 覆蓋率與 Speedometer 長期趨勢。

## 先例

- **Kitesurf（`kitesurf.dev/wpt`、`kitesurf.dev/benchmarks`）**：本 RFC 介面、KPI、雙視角切換、三層下鑽、互動橫條與 `How we measure` 的直接設計參考。差異在於 Kitesurf 只跑已納管子集並借用 `wpt.fyi` Chrome 的 subtest 數當灰色分母，而 machopo 在固定開發機實跑全量 WPT，讓未納管目錄也有真實通過率與納管候選推薦；另外在 Benchmarks 頁補上歷史趨勢折線圖。
- **Servo（`wpt.servo.org` / `servo/wpt-dashboard`）**：同樣將監控網站與歷史數據獨立於主 repo 之外，以靜態站點＋定期彙整 JSON 呈現 WPT 總通過率、頂層目錄趨勢與每次更新差異。本 RFC 沿用其獨立 repo 與零後端架構，並加上單檔 subtest 明細與 Speedometer 追蹤。
- **Chromium（`wpt.fyi` + ChromePerf / Pinpoint）與 Ladybird（`wpt.fyi`）**：皆將「日常回歸（`TestExpectations`）」與「全量覆蓋率掃描（無視預期、關掉 unexpected restart）」徹底分流。本 RFC 採用同樣的分流原則，但不自建後端資料庫。

## 已決定的事項

1. **WPT 採完整三層下鑽（目錄 → 檔案 → 單條 subtest 訊息），且明細與目錄樹不進入 git 歷史（1A）**（2026-11-29，使用者決定）：累積歷史與摘要 JSON 存於獨立 repo 的 `main`，最新一次的 `tree.json`、檔案與 subtest 失敗明細按目錄切檔打包覆蓋上傳至固定 Release tag `latest`。理由：兼顧與 `kitesurf.dev/wpt` 同等的除錯體驗，同時避免每次 15–30 MB 明細與 400 KB 目錄樹造成 git repo 膨脹（每年歷史增量不到 500 KB）。不選只到檔案層級（1B）：無法在網頁直接看失敗斷言。
2. **WPT 網站由全量 WPT 掃描單一來源驅動，頁面提供 `All WPT` 與 `Enrolled (include.txt)` 雙視角切換（2B）**（2026-11-29，使用者決定）：一次全量掃描後以 `tests/wpt/include.txt` 與 `tests/wpt/metadata/` 交叉標記，不另行混接 `.github/workflows/nightly.yml` 數據。理由：架構單純，兩種視角永遠對應同一組 commit 與同一套硬體結果；日常回歸仍交由 `.github/workflows/nightly.yml` 獨立守門。不選雙來源混接（2A）：避免兩套執行環境（GitHub `lavapipe` vs Steam Machine GPU）的數字在同條曲線交錯造成假性震盪。
3. **Benchmarks 頁面第一版專注 Speedometer 3.1，介面預留分頁擴充（3A）**（2026-11-29，使用者決定）：首版完整呈現 Speedometer 3.1 的 KPI、依機器分組趨勢、各 suite 橫條與展開 sub-test 明細及 `How we measure`。理由：聚焦核心需求且與既有 `python3 scripts/bench.py speedometer` 資料完全對齊。不選首版一併納入 `blink-perf`（3B）：先縮小首版範圍，資料結構與頂部分頁留好擴充點即可。
4. **在固定開發機（Steam Machine，x86-64 SteamOS）以本機指令／系統排程主動發佈，並將主站與監控數據獨立於專屬公開 repo `machopo.org`（4A ＋ 獨立主站 repo）**（2026-11-29，使用者決定）：`machopo` 主 repo 只保留測試與彙整腳本；Steam Machine 透過本機 git 與 `gh` CLI 推送輕量 JSON 到 `machopo.org` 的 `main`（先 rebase 且只動 `data/`，不干擾手動維護的官網首頁）並覆蓋上傳其 `latest` Release，由該 repo 自己的 GitHub Actions 部署 GitHub Pages。理由：主 repo 零前端／分支／假 Release 污染，且與專案主站同網域（`/`、`/wpt/`、`/benchmarks/`），同時避免 Public repo 掛 `self-hosted` runner 的安全風險與資源干擾。不選放在主 repo 的 `dashboard-data` 分支、另開獨立 `machopo-dashboard` 子站 repo 或掛 `self-hosted` runner（4B）。
5. **全量 WPT 預設採用 `release` profile，保留 `--profile` 切換（P2）**（2026-11-29，使用者決定）：`wpt-full` 預設編譯與執行 `--profile release`（亦可選 `--profile perf` 共用 Speedometer 執行檔，或 `--profile ci` 開啟 debug 檢查）。理由：全量覆蓋率掃描以貼近實際發布行為與執行速度優先，不讓 `ci` profile 的 debug 交叉檢查拖慢全量掃描或將非 crash 問題計為 `CRASH`；debug 檢查持續由 `.github/workflows/nightly.yml` 守住。不選預設 `ci`（P1）。
6. **全量 WPT 維持標準逾時（`--timeout-multiplier 1`）（T1）**（2026-11-29，使用者決定）：沿用上游 WPT 預設逾時，首次於 Steam Machine 實跑後再視需要將極少數無限卡死或 OOM 的檔案加入 `full-exclude.txt`。理由：與 `wpt.fyi` 及 `docs/testing.md` 口徑一致，避免縮短 timeout 造成合法慢測試的假性 `TIMEOUT`。不選縮短逾時（T2）。
7. **Speedometer 歷史自 Steam Machine 首次標準量測建立乾淨基線，不匯入過往 RFC `progress.md` 手抄紀錄（H1）**（2026-11-29，使用者決定）：`data/benchmarks/history.json` 僅收錄由 `bench-export` 產出的完整結構化紀錄，並依 `machine_id` 分組。理由：舊紀錄多在不同硬體上量測且缺少逐 sub-test 與完整環境欄位，混入反而降低趨勢圖可讀性。不選一次性歷史匯入（H2）。
8. **主站 `machopo.org` 採零建置原生 HTML/CSS/JS/SVG 與乾淨目錄網址（`/`、`/wpt/`、`/benchmarks/`）**（2026-11-29，使用者決定）：沿用零依賴、零 npm 建置架構並利於以 machopo 自身實測開啟官網；目錄結構為 `site/index.html`、`site/wpt/index.html`、`site/benchmarks/index.html`、`site/assets/`，全採相對路徑；同時在 `dirs/` 分片加入「超過 20,000 subtests 亦切二層 shard」條件，避免子測試密集目錄（如 `editing/`、`wasm/`）造成單檔數十 MB 載入。不選於第一版引入 Astro / Vite 框架或 `.html` 扁平檔名。

## 待決定

無（第 1–4 段設計均已確認）。

## 之後的可能

- 串接 `scripts/features.py` 的 `WEB_FEATURES.yml` 與 Chrome 網頁使用量，於 WPT 頁面新增「依真實網頁使用量加權的 Baseline / web-features 覆蓋率」視圖（取代目前只能靠 `tests/wpt/include.txt` 推估的限制）。
- Benchmarks 頁面新增 `Blink Perf`（`python3 scripts/bench.py blink-perf`）與 `Tile Raster`（`python3 scripts/bench.py raster`）分頁。
- 對接 `wpt.fyi` 上傳 `wptreport.json`，在公開跨瀏覽器矩陣中與 Chrome / Firefox / Safari / Ladybird / Servo 直接並列比對。
- 若未來改用 Cloudflare Pages 或自架 domain，同一套靜態輸出與 JSON 可零修改搬遷。

# RFC 0133 的進度：WPT 全量覆蓋率與 Speedometer 監控網站

- 開始日期：2026-11-29
- 完成日期：2026-11-30
- 平台：Linux x86-64（SteamOS 3.9.5 ＋ Ubuntu 24.04 `machopo-dev` Distrobox 容器，AMD Custom CPU 1772 12 執行緒、AMD RDNA3 NAVI33 RADV Vulkan GPU、Rust `1.99.0`、Chrome for Testing `152.0.7977.82`）

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 第 1 段：全量 WPT 執行器與資料彙整引擎（`machopo`） | 已完成 | 2026-11-29 |
| 第 2 段：Speedometer 3.1 匯出與偵測（`machopo`） | 已完成 | 2026-11-29 |
| 第 3 段：純靜態主站與監控前端（`machopo.org` ＋ `machopo` 的 `serve`） | 已完成 | 2026-11-29 |
| 第 4 段：發佈管線、GitHub Pages 自動部署與 Steam Machine 排程（`machopo` ＋ `machopo.org`） | 已完成 | 2026-11-30 |

## 驗收

| 領域 | 測了什麼 | 怎麼驗證 |
| --- | --- | --- |
| `wptrunner_machopo` 擴充 | `--no-restart-on-unexpected`、`--no-fail-on-unexpected`、`--reftest-screenshot none`（繞過上游 parser 限制）、`--chunk-type hash`、`--quiet` 精簡進度輸出，且維持 `test.py wpt` 預設不變 | `python3 scripts/metrics_test.py`、`python3 scripts/wpt_expectations_test.py`、`python3 scripts/test.py wpt dom/lists/ --no-build --processes 4` |
| 全量 WPT 掃描與彙整 | 六類狀態分類、0-subtest 合成單位、`All WPT` / `Enrolled` 雙視角、靜態 `.ini` 預期與 OS 條件、超過 1,000 檔或 20,000 subtests 切二層 shard、300 字元訊息截斷、退步／進步／納管候選（含祖先修剪）、分片續跑、`tests/wpt/full-exclude.txt` 理由檢查與 2 支 PAC 測試排除 | `python3 scripts/metrics_test.py`、`python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage1.toml`、實跑 `python3 scripts/metrics.py wpt-full --no-build --chunks 8 --processes 20 --machine steam-machine` |
| Speedometer 3.1 匯出與 Linux Chrome pipe | 官方總分換算與幾何平均、`median`/`p95`/`min`/`first`、sub-test `sync`/`async`、無效 suite 總分歸 `null`、`machine_id` 硬體隔離、>5% Chrome 基線漂移兩條分支與退步偵測、`memory_by_process` 匯出、Linux `bash` 搬移兩位數 fd 3/4 pipe 修正 | `python3 scripts/metrics_test.py`、`python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage2.toml`、`python3 scripts/bench/speedometer/speedometer_test.py`、`python3 scripts/bench/blink_perf/blink_perf_test.py`、`python3 scripts/bench/raster/raster_test.py`、`python3 scripts/bench/census/census_test.py` |
| `machopo.org` 零建置靜態主站與 `serve` | 首頁 `/`、`/wpt/` 雙視角＋5 KPI＋SVG 趨勢＋變化面板＋三層下鑽（含萬條 subtest 分批渲染）、`/benchmarks/` 硬體隔離＋互動雙橫條＋展開 sub-test 與 process RSS＋`How we measure`、System/Light/Dark 主題、URL 狀態同步、`serve` 路由／302 目錄轉址／路徑穿越與反斜線防護 | `python3 scripts/metrics_test.py`、`python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage3.toml`、Chrome for Testing 152 與 `machopo` headless 端到端驗證 |
| `publish` 發佈管線、GitHub Pages 與排程 | 乾淨工作樹與分支守衛、先 `git pull --rebase`、只 stage `data/`、去重歷史與多機合併、既設遠端先上傳滾動 `latest` Release 再 push 防競態、空遠端 bootstrap 順序、`--dry-run` / `--no-push` / `--skip-release`、`machopo.org` 的 `deploy.yml` / `site/CNAME` / `.nojekyll` 與 Steam Machine 雙 `systemd --user` timer | `python3 scripts/metrics_test.py`、`python3 scripts/test.py mutate rfcs/0133-wpt-benchmark-dashboard/mutations-stage4.toml`、實測 `python3 scripts/metrics.py publish` 推上 `https://machopo.org/` 並驗證 HTTPS 與所有端點 `200 OK` |

## 做過的檢查

- **找到並修掉的真實問題**：
  1. `scripts/bench/common.py` 的 `start_with_pipe` 原先用 `sh` 搬移 pipe fd，在 Ubuntu 24.04（`/bin/sh` 為 `dash`）拒絕兩位數 fd（`>= 10`）；改用 `bash` 經兩個暫存 fd 兩段搬移，補上高編號 fd 回歸測試，並更新 `docs/limitations.md` 移除 Linux 的未驗證標記（保留 macOS）。
  2. 全量 WPT 首次試跑抓到全 WPT 僅有的 2 支 `pac` 測試（`infrastructure/server/test-pac.html`、`preload/preconnect.html`）因 `machopodriver` 不支援 WebDriver `proxy` capability 而觸發 `CRITICAL Max restarts exceeded`；已加入 `tests/wpt/full-exclude.txt`。
  3. 空 metadata 全量跑時 `mozlog` 的 `mach` formatter 每片傾印 ~92 MB / 98 萬行 unexpected 明細；於 `tests/wpt/wptrunner_machopo/wptrunner_machopo/run.py` 新增 `--quiet` 與 `ProgressHandler` 精簡進度輸出（不影響 `test.py wpt` 預設）。
  4. 實測 `editing/`、`wasm/` 檔數不到 1,000 但單檔達 14–27 MiB；於 `shard_records` 補上 `SHARD_SUBTEST_LIMIT = 20000` 切二層 shard。
  5. 實作期間確認以專案主站 `git@github.com:machopo/machopo.org.git` 取代原暫名 `machopo-dashboard`，並將腳本自 `dashboard.py` 改名為 `metrics.py`（暫存目錄 `target/metrics/`、旗標 `--site-repo`、環境變數 `MACHOPO_SITE_REPO`），同步更新本 RFC 與 `docs/testing.md`。
- **單元與腳本測試**：
  - `python3 scripts/metrics_test.py`：21/21 通過。
  - `python3 scripts/wpt_expectations_test.py`（13）、`sanity_numerics_test.py`（10）、`ci_patches_test.py`（15）、`mutate_test.py`（5）全數通過。
  - `speedometer_test.py`（142 通過、4 skipped，含真實 Linux Chrome for Testing；註：`test_profiles_of_both` 偶見既有 `profiles.py` 負 `timeDelta` 造成 0.002 ms 誤差，本次未改 `profiles.py`）、`blink_perf_test.py`（46 通過、1 skipped）、`raster_test.py`（13 通過）、`census_test.py`（5 通過）。
- **Mutation test（共 48 條、48/48 全數抓到）**：
  - `mutations-stage1.toml`：20/20 抓到。
  - `mutations-stage2.toml`：11/11 抓到（首輪抓出 `score_chrome` 分支漏測缺口並補齊雙分支測試）。
  - `mutations-stage3.toml`：7/7 抓到（首輪抓出 POSIX 反斜線防護測試缺口並補齊）。
  - `mutations-stage4.toml`：10/10 抓到。
- **全量實跑與首次基線**：
  - Steam Machine 全量 8/8 WPT（`release`、`--processes 20`）：總耗時 **113.3 分鐘（6,796s）**、RAM 穩定 ~8.4 GiB / 15 GiB、0 CRITICAL；涵蓋 **69,208 檔 / 2,042,912 subtests**，All WPT **43.7% subtests / 37.4% files**（Enrolled **81.9% subtests / 73.5% files**），全量僅 1 支 crash（`/css/css-syntax/crashtests/unclosed-open-brackets.html`）並檢出 75 個 `enroll_candidates`。`../third_party/wpt` 維持未變動。
  - Steam Machine Speedometer 3.1 首次基線（使用者明確要求量測）：20/20 suites 有效、**machopo 17.89 vs Chrome 26.17**（幾何平均 **1.463×**、peak RSS **651.8 MiB**）。
- **瀏覽器端到端與正式上線驗收**：
  - Chrome for Testing 152 headless（CDP pipe 連本機 `metrics.py serve`）：實測真實 8/8 資料、空資料三頁優雅狀態、合成無效 suite / 漂移 / 退步警示全部通過且零 console/JS 錯誤；亦以 `target/release/machopo --remote-debugging-pipe --headless` 實測開啟 `/`、`/wpt/`、`/benchmarks/` 皆正確渲染。
  - 實跑 `python3 scripts/metrics.py publish` 首次推上 `machopo/machopo.org`（`wpt-details-latest.tar.gz` 壓縮後 16.3 MiB / 442 檔、`wpt-prev-status.json.gz` 458 KiB），啟用 GitHub Pages（`GitHub Actions`）並綁定 Cloudflare DNS 與 **Enforce HTTPS**，`deploy.yml` 18 秒部署完成，實測 `https://machopo.org/`、`/wpt/`、`/benchmarks/`、`data/wpt/latest.json`、`tree.json`、`dirs/dom/_root.json`、`data/benchmarks/latest.json` 全回 `200 OK`。
- **收尾全工作區檢查（2026-11-30，rebase 至最新 `origin/main` 後）**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`scripts/sanity.py` 全 7 項（`unsafe`、`deps`、`spans`、`boundary`、`tests`、`numerics`、`docs`）與 `cargo test --workspace` 全數通過（註：`shell` 的 `renderer_sandbox::` 18 項於 SteamOS 主機端實測全數通過，`machopo-dev` 容器內僅 `a_renderer_process_is_told_the_zone_a_copied_localtime_is` 受限於容器 `/etc` bind-mount）。

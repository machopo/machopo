# RFC 0271 的進度：每天編好的 machopo 和下載頁

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-26

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 試跑的工具：`scripts/dist.py smoke` | ✅ | 2026-12-26 |
| 1b `nightly-release.yml`：三個平台編、試跑、量時間、記憶體和大小 | 🚧 寫好了，還沒有在 runner 上跑過 | |
| 2 打包 | | |
| 3 發佈和下載頁 | | |
| 4 簽章 | | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 試跑抓得到：JS 或 WebAssembly 算錯、畫出來的不對（包括拍到當掉的頁面）、wasm 腳本沒有作用、renderer 當掉、GPU process 重開、`machopo` 自己結束 | `python3 scripts/dist_test.py`（`ci.yml` 也跑） |
| 真的 `machopo` 過得了試跑 | `python3 scripts/dist.py smoke target/perf/machopo` |

## 做過的檢查

### 第 1 段

2026-12-26，macOS 26.7.3、M4。沒有改 Rust 的程式。

- **測試**：`dist_test.py` 12 個都過。
- **真的執行檔**：本機當天編的 `perf` build 過，約 0.5 秒。`details.md` 的「hardened runtime」那四種簽章也拿來試：正常的兩種過；什麼都不給的說 `Target crashed`；只給 `allow-jit` 的說 `a renderer crashed (killed, 9)`，就是只看截圖時漏掉的那一種。
- **mutation test**：`mutants-1.toml` 15 條，都抓到。其中兩條（不問有沒有當掉、等完才看）第一次是跑到時間上限才算抓到：測試給的等待時間是一小時。改成 3 秒，現在 4 秒就抓到。
- **workflow**：YAML 和 shell 的語法、macOS 的步驟（除了編）在本機照跑過。Linux 和 Windows 的步驟沒有跑過。

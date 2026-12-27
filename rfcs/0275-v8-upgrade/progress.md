# RFC 0275 的進度：V8 升到 16.0，打開它的 sandbox，之後跟著修正走

開始日期：2026-12-27

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 兩個 fork 搬到 16.0（Linux） | ✅ | 2026-12-27 |
| 2. machopo 用上它（Linux），第一次量 Speedometer | 🚧 | |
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

### 第 1 步（2026-12-27，Linux）

`rusty_v8` 的 fork：上游 `v158.1.0` 加 24 個 commit，每個只做一件事；V8 的 fork：Chromium 的 `01ea1430edb`（16.0.141.32）加 4 個。兩個都還只在本機。

- **fork 自己的測試**，release：22 個測試檔和文件裡的範例都過（`test_api` 339 項過，2 項標成 `#[ignore]`）。debug（V8 的 `DCHECK` 全開）：也都過，但 `test_api` 要把 `isolate_drop_order` 分開跑。它是應該 panic 的測試，會留下一個沒釋放的 isolate；之後同一個 process 做 snapshot，V8 的 debug 檢查發現 snapshot 和還活著的 isolate 用的不同，就中止。上游的 CI 用 nextest，每個測試一個 process，所以碰不到。
- **每個 commit 單獨檢查**：24 個都用 `cargo check` 編過 Rust、用 clang 檢查過 `binding.cc` 的語法。前三個有上游本來就有的一個警告，第四個 commit 修掉。最後一個 commit 的內容和跑過測試的檔案完全一樣。
- **V8 內部的位置**：`static_assert` 在 release 和 debug 都編過；bindgen 用 V8 帶的 libclang 和 Fedora 的 libclang，產生的 `src_binding.rs` 一樣。
- **函式庫的大小**：153 MB（release，沒有壓縮），15.2 的是 217 MB。機器碼差不多（43.1 MB，原本 42.9 MB）；少的主要是除錯資訊和符號。
- **`machopo/make_crate_test.py`**：9 項過。
- **還沒有做的**：Windows 和 macOS 的（第 3 步）；`machopo-release.yml` 的改動要等 push 才跑得到。

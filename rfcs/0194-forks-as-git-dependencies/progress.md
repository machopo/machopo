# RFC 0194 的進度：不先同步 `../third_party` 就能 build（fork 改成 Cargo 的 git 依賴）

開始日期：2026-12-11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. taffy、vello、wasmtime 改成 git 依賴，加上 `ci.py fork` | 做完，等審核 | 2026-12-11 |
| 2. rusty_v8 的精簡 crate（`machopo-crate` branch） | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 沒有 `../third_party` 的新 checkout 只要 `cargo run` | CI 的一個 job 不跑 `ci.py third-party` 就 `cargo build`；本機在沒有 `../third_party` 的目錄試一次 |
| 改 fork 的流程 | `ci.py fork <名稱>` 之後改 checkout 裡的一行，machopo 的 build 用到它；`ci.py fork --off` 之後回到釘的 commit |
| 第一次 build 抓的量不比 `ci.py third-party` 多 | 量 `~/.cargo/git` 和 `ci.py third-party` 抓的大小 |

## 做過的檢查

每一步一段：日期和平台；新的測試；mutation test（弄壞了什麼、哪個測試失敗、沒抓到的和原因）；手動確認；跑過的檢查和測試數字。

### 第一階段（2026-12-11，Linux x86-64）

- **wasmtime fork**：`machopo` 分支多一個 commit `ab018867`（`.gitmodules` 的三個測試子模組 `update = none`，`README.machopo.md` 和 `machopo/elise_tests.py` 的提示改成 `git submodule update --init --checkout`），用另一個 index 做出來，沒動 `../third_party/wasmtime` 的工作目錄（裡面有一份不是這次的未提交變更，`crates/environ/src/gc.rs`），push 到 fork。
- **Cargo 抓了什麼**：三個 fork 的 `cargo fetch` 19 秒。`~/.cargo/git/db` 只有 `refs/commit/<rev>`（wasmtime 17,305 個 commit、162 MB；vello 15 MB；taffy 14 MB），checkout 93 MB、10 MB、40 MB；wasmtime checkout 的三個測試子模組是空的。`cargo build` 3 分 13 秒，通過。
- **手動確認 `ci.py fork`**：`ci.py fork vello` 把已有的 shallow checkout 補成完整的歷史，在上一層寫 `[patch]`；`cargo metadata` 的 `vello_cpu`、`vello_common`、`glifo` 改成 `../third_party/vello` 的；`ci.py fork` 列出 vello 被 patch；`--off` 之後回到 `~/.cargo/git/checkouts`，`Cargo.lock` 和 patch 之前一樣。
- **新的測試**：`scripts/ci_patches_test.py` 的 `Forks`（12 個：Cargo.toml 的 pin、沒有 checkout 時 patch 的檢查、沒有 patch 的不抓、`fork` 的 clone 和 patch 和 `--off`、設定只剩它時刪掉檔案、分支超過 pin、已有的 shallow checkout、落後 pin 的 checkout、`update = none` 的子模組、手寫的 `[patch]`、清單和 `third-party` 的提示、不認得的名稱）和 `Pins`（repo 自己的 pin）；`scripts/sanity_numerics_test.py` 的 `ForkPaths`。`ci_patches_test.py` 31 個、`sanity_numerics_test.py` 11 個，通過。
- **Mutation test**（`mutations.toml`）：20 條（`ci.py` 18 條、`sanity.py` 2 條）全部抓到；`target/mutate/originals/` 跑完是空的。寫測試時抓到自己的錯：`ForkPaths` 第一版只換了 `THIRD_PARTY`，`path_exists` 從 repo 的位置解析，讀到真的 `../third_party`；改成連 `ROOT` 一起換。`--off` 留下寫入時加的空行，修了。
- **檢查**：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通過；`cargo test --workspace` 67 個 binary，7,080 個通過、0 個失敗、2 個 ignored。`sanity.py` 七項、`wpt_expectations_test`、`mutate_test`、`gc_wait_test`、`metrics_test` 通過。

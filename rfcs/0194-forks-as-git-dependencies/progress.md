# RFC 0194 的進度：不先同步 `../third_party` 就能 build（fork 改成 Cargo 的 git 依賴）

開始日期：2026-12-11

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. taffy、vello、wasmtime 改成 git 依賴，加上 `ci.py fork` | 做完，等審核 | 2026-12-11 |
| 2. rusty_v8 的精簡 crate（`machopo-crate` branch） | 做完，等審核 | 2026-12-11 |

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

### 第二階段（2026-12-11，Linux x86-64）

- **fork 的 commit**（push 到 `machopo`，2026-12-11）：`c9fb7dc`（`links = "v8"`、`cargo:root`、`build.rs` 從 `machopo-prebuilt-tag` 讀 tag）、`e37f632`（`machopo/make_crate.py`、`crate-v8-files.txt`、`machopo-crate.yml`，`machopo-release.yml` 在 release 之後跑它）、`a14da4c`（`README.machopo.md` 的「Crate commits」和「Local modifications」，`make_crate_test.py`）、`e8a3c53`（`--prebuilt-unchanged`；誤把 `machopo/__pycache__` 的 `.pyc` 一起 commit 了）、`fc43190`（拿掉 `.pyc`、`.gitignore` 加 `__pycache__/`；沒有改寫已經 push 的歷史）。
- **release 和精簡 commit**：先打了 `machopo-v152.2.0-38`，release 開始之後改成用 `-37`（第 11 條）：取消 release、刪掉沒有檔案的 `-38` release 和 tag。fork 的預設分支改成 `machopo`（第 12 條）之後手動跑 `machopo-crate.yml`（source `fc43190`、tag `-37`、`prebuilt-unchanged` 寫 `links`）：每一步成功，做出 `44a64b1`（179 個檔案、2,309 KiB、沒有 submodule），push 了 `machopo-crate` 分支和 `machopo-crate-fc43190ec082`。`Cargo.toml` 的 `v8` 換成它：`cargo fetch` 0.8 秒，`~/.cargo/git/db` 多 568 KB、checkout 2.8 MB；`Cargo.lock` 只多 `source` 一行。
- **試做的精簡 crate**（push 之前）：用 `make_crate.crate_files` 從 `e37f632` 和 `-37` 做出 178 個檔案，`v8` 暫時用 path 指過去：`v8` 的 build script 印出 `cargo:root`、從檔案讀到 `-37`、從 mirror 下載；第二次 build 不重跑任何 build script；`cargo test -p bindings -p dom_js` 945 個通過、0 個失敗。
- **新的測試**：fork 的 `machopo/make_crate_test.py` 9 個（crate 的內容和拿掉的檔案、V8 的檔案取 source 記錄的 submodule commit 而不是 checkout 現在的、清單裡的檔案不在時停下、寫出的檔案保留 mode、release 之後只改 Rust 和文件的可以、改到 prebuilt 的或 submodule 的不行、不是 release 後代的不行、commit 接在分支的上一個之後、同樣的 tree 不另做、checkout 的 index 和檔案不動、`--prebuilt-unchanged` 沒給理由時不做、給了理由寫進訊息）。`ci_patches_test.py` 加 4 個（精簡 commit 的 fork 在 `Source:` 的 commit 上、沒有 `Source:` 時報錯、要整套 submodule 的全部拉下而 `update = none` 的不拉也不算缺、`ci.py v8` 在 rusty_v8 沒 patch 進來時不編），共 35 個；`browser` 的 UA 測試改成檢查 Chrome 的版本和 workspace 的 `v8` 的主版本一樣（`env!("RUSTY_V8_MIRROR_TAG")` 隨 `.cargo/config.toml` 那一行拿掉）。
- **手動確認 `ci.py fork rusty_v8`**：已有的 checkout 在 `fc43190`，說「at fc43190ec082」和要設的 `RUSTY_V8_MIRROR_TAG=machopo-v152.2.0-37`，在上一層寫 `[patch]`；`tools/win`（上游的 `update = none`）沒被拉。第一版帶 `--checkout` 會蓋過 `update = none`，每次都拉它，改掉並補了測試。`--off` 之後 `cargo metadata` 的 `v8` 回到精簡 commit、上一層的設定檔刪掉、fork 的 checkout 乾淨。
- **Mutation test**（`mutations.toml`，兩個階段一起）：43 條全部抓到（第二階段 23 條：`make_crate.py` 11 條、fork 的 `build.rs` 3 條、`bindings` 的 `build.rs` 1 條、`ci.py` 7 條、UA 1 條）；fork 的 `build.rs` 那幾條在 `ci.py fork rusty_v8` 之後跑（machopo 才編得到 checkout）。`target/mutate/originals/` 跑完是空的。第一階段的「a branch past the pin checked out as it is」因為 `checkout_for_work` 改寫，`from` 跟著改。
- **檢查**（`v8` 用精簡 commit）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通過；`cargo test --workspace` 67 個 binary，7,080 個通過、0 個失敗、2 個 ignored。`sanity.py` 七項、`sanity_numerics_test`、`ci_patches_test`、`mutate_test`、`wpt_expectations_test` 通過；fork 的 `make_crate_test.py` 通過。
- **還沒確認的**：沒有 `../third_party` 的全新 checkout 只靠 `cargo run`（驗收的第一項）由 CI 的 `lint` job 在 push 之後守住；本機的 `~/.cargo` 已經有快取，沒有另外在空的目錄試。

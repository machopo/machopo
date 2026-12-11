# RFC 0194 的進度：不先同步 `../third_party` 就能 build（fork 改成 Cargo 的 git 依賴）

開始日期：2026-12-11
完成日期：2026-12-11（Linux x86-64，Fedora；macOS 和 Windows 沒有試）

## 驗收

| 項目 | 怎麼驗證 | 結果 |
| --- | --- | --- |
| 沒有 `../third_party` 的新 checkout 只要 `cargo run` | 在上一層沒有 `third_party` 的目錄 clone `0194`、用空的 `CARGO_HOME` 跑 `cargo build`；CI 的 `lint` job 在同步 `../third_party` 之前跑 clippy | 本機：`cargo build` 5 分 34 秒成功，`cargo run -- --help` 印出說明。CI（`0194` 的 push）：`lint` 的 fmt 和 clippy 在同步之前通過，`test` 通過 |
| 改 fork 的流程 | `ci.py fork <名稱>` 之後 machopo 用 checkout 編；`ci.py fork --off` 之後回到釘的 commit | vello 和 rusty_v8 都手動走過（下面的「手動確認」） |
| 第一次 build 抓的量不比 `ci.py third-party` 多 | 空的 `CARGO_HOME` 的 `git/`，和 `ci.py third-party` 的 shallow clone（三個 fork 在同樣的 commit 用 `--depth 1` 抓，V8 量現在的子模組） | 磁碟少：約 336 MB（git 資料 190 MB、checkout 146 MB）對約 420 MB（三個 fork 約 180 MB、rusty_v8 的 `v8` 子模組工作目錄 198 MB 加 git 資料 39 MB）。下載多：git 資料約 190 MB（wasmtime 162 MB、vello 15 MB、taffy 14 MB、rusty_v8 0.6 MB）對約 72 MB（V8 39 MB、wasmtime 28 MB、vello 2.1 MB、taffy 2.2 MB）；Cargo 不 shallow，wasmtime 的完整歷史佔了大半。接受（已決定 13） |

## 做過的檢查

**fork 的修改**：

- wasmtime：`ab018867`，`.gitmodules` 的三個測試子模組 `update = none`，`README.machopo.md` 和 `machopo/elise_tests.py` 的提示改成 `git submodule update --init --checkout`。
- rusty_v8（`machopo` 分支到 `fc43190`）：`links = "v8"` 和 `cargo:root`、`build.rs` 讀 `machopo-prebuilt-tag`；`machopo/make_crate.py`、`crate-v8-files.txt`、`make_crate_test.py`；`machopo-crate.yml`，`machopo-release.yml` 在 release 之後呼叫它；`--prebuilt-unchanged`；`README.machopo.md`。途中誤把 `machopo/__pycache__` 的 `.pyc` 一起 commit 並 push（`e8a3c53`），下一個 commit 拿掉並在 `.gitignore` 加 `__pycache__/`，沒有改寫已經 push 的歷史。
- 第一個精簡 commit：先打了 `machopo-v152.2.0-38`，release 開始之後改成用 `-37`（已決定 11）：取消 release，刪掉沒有檔案的 `-38` release 和 tag。fork 的預設分支改成 `machopo`（已決定 12）之後手動跑 `machopo-crate.yml`（source `fc43190`、tag `-37`、`prebuilt-unchanged` 寫 `links`），每一步成功，做出 `44a64b1`（179 個檔案、2,309 KiB、沒有子模組）和 tag `machopo-crate-fc43190ec082`。

**Cargo 抓了什麼**：Cargo 1.99.1 對完整的 commit hash 只抓 `refs/commit/<rev>`，不 shallow；wasmtime 17,305 個 commit。wasmtime checkout 的三個測試子模組是空的。`v8` 換成精簡 commit 時 `cargo fetch` 0.8 秒，`Cargo.lock` 只多 `source` 一行。

**手動確認**：

- `ci.py fork vello`：把已有的 shallow checkout 補成完整的歷史，在上一層寫 `[patch]`；`cargo metadata` 的 `vello_cpu`、`vello_common`、`glifo` 改成 `../third_party/vello` 的；`ci.py fork` 列出 vello 被 patch；`--off` 之後回到 `~/.cargo/git/checkouts`，`Cargo.lock` 和 patch 之前一樣。
- `ci.py fork rusty_v8`：checkout 停在精簡 commit 的 `Source:`（`fc43190`），說出要設的 `RUSTY_V8_MIRROR_TAG=machopo-v152.2.0-37`；`tools/win`（上游的 `update = none`）沒被拉。第一版帶 `--checkout` 會蓋過 `update = none`，每次都拉它，改掉並補了測試。`--off` 之後 `v8` 回到精簡 commit，上一層的設定檔刪掉。
- push 之前用 `make_crate.crate_files` 試做的精簡 crate（178 個檔案）：`v8` 的 build script 印出 `cargo:root`、從檔案讀到 `-37`、從 mirror 下載；第二次 build 不重跑任何 build script；`cargo test -p bindings -p dom_js` 945 個通過。

**新的測試**：`scripts/ci_patches_test.py` 的 `Forks` 和 `Pins`（Cargo.toml 的 pin、patch 的檢查、`fork` 的 clone、patch、`--off`、checkout 和 pin 的關係、子模組、精簡 commit 的 `Source:`、`ci.py v8` 要先 `fork rusty_v8`），共 35 個；`scripts/sanity_numerics_test.py` 的 `ForkPaths`；fork 的 `machopo/make_crate_test.py` 9 個；`browser` 的 UA 測試檢查 Chrome 的版本和 workspace 的 `v8` 的主版本一樣。

**Mutation test**：43 條全部抓到：`ci.py` 25 條、`sanity.py` 2 條、`make_crate.py` 11 條、fork 的 `build.rs` 3 條、`bindings` 的 `build.rs` 1 條、UA 1 條。fork 的 `build.rs` 那幾條在 `ci.py fork rusty_v8` 之後跑，machopo 才編得到 checkout。寫測試時抓到自己的錯：`ForkPaths` 第一版只換了 `THIRD_PARTY`，讀到真的 `../third_party`；`--off` 留下寫入時加的空行；`ci.py v8` 的測試第一版在 mutant 存活時會真的開始編 V8，改成把 `subprocess.run` 換掉。

**檢查**（`v8` 用精簡 commit）：`cargo fmt --check`、`cargo clippy --workspace --all-targets -- -D warnings` 通過；`cargo test --workspace` 67 個 binary，7,080 個通過、0 個失敗、2 個 ignored。`sanity.py` 七項、`sanity_numerics_test`、`ci_patches_test`、`mutate_test`、`wpt_expectations_test` 通過。

**CI 第一次跑**（push `0194`）：`lint` 的 `sanity.py docs` 報了 17 個問題：CI 的 `../third_party` 沒有 fork 的 checkout，文件引用的「`README.machopo.md` 的某一節」和 `../third_party/*/README.machopo.md` 找不到東西（本機有 checkout，沒抓到）。改成 fork 沒有 checkout 時這兩種都不檢查（`forks_missing`），`ForkPaths` 補上 pattern 的兩種情況。本機用只有 WPT 的 `../third_party` 跑 `sanity.py docs` 重現和確認；三條 mutation 都抓到，其中「沒有 checkout 時照樣檢查 `README.machopo.md` 的節」只有那樣跑才抓得到，由 CI 的 `lint` 守住。

# RFC 0194：不先同步 `../third_party` 就能 build（fork 改成 Cargo 的 git 依賴）

- 開始日期：2026-12-11
- 狀態：✅ 已完成：2026-12-11
- 細節：無（量到的數字和其他做法的比較都在這份）

## 摘要

machopo 用到的四個 fork（rusty_v8、taffy、vello、wasmtime）改成 Cargo 的 git 依賴，在 `Cargo.toml` 釘 commit。新的 checkout 只要 `cargo run`，不用先跑 `python3 scripts/ci.py third-party`。

rusty_v8 不直接當 git 依賴：Cargo 會遞迴抓它的 24 個子模組（V8 和 Chromium 的 build 依賴），而用 prebuilt 的 V8 時這些都用不到。改成由 fork 的 workflow（`machopo-crate.yml`，發 prebuilt 之後自動跑，只改 Rust 時手動跑）在一條專用的 branch 上產生「只有 prebuilt 需要的檔案」的精簡 commit，machopo 釘那個 commit；精簡 commit 也記下它搭配哪個 release 的 prebuilt。驗收和量到的數字在 `progress.md`。

要改 fork 時，才用 `ci.py` 把完整的 fork 拉到 `../third_party` 底下，並用 Cargo 的 `[patch]` 指過去（和現在改 elise、sunaba 的做法一樣）。

## 動機

現在 `Cargo.toml` 用 `path = "../third_party/..."` 指向四個 fork，`bindings` 的 build script 也從 `../third_party/rusty_v8/v8/` 讀 V8 的原始碼。所以新的 checkout 第一步一定是 `ci.py third-party`：它 clone 四個 fork（rusty_v8 連同 `v8` 子模組）、WPT、Speedometer 和 Blink 的 perf tests，build 之前沒有別的路。

問題：

- **第一次 build 多一個步驟**，而且這個步驟和 Cargo 無關：忘了跑，錯誤是「找不到 `../third_party/rusty_v8/Cargo.toml`」，看不出該做什麼。
- **釘的 commit 有兩個來源**：fork 的 commit 在 `third_party.toml`，V8 的 prebuilt 在 `.cargo/config.toml` 的 `RUSTY_V8_MIRROR_TAG`。rusty_v8 還有「tag 之後只改了 Rust」的特例（`third_party.toml` 的 `rev` 和 `ci.py` 檢查 V8 的部分沒變）。每台機器的 checkout 都要跟著動，`ci.py` 也要負責檢查它們對得上。
- **`bench.py --against` 要求兩個版本釘一樣的 `../third_party`**：兩個版本共用同一份 checkout。
- **只用 machopo 的人也要有每個 fork 的 checkout**，雖然他們不改 fork。

目標：

1. 新的 checkout（有 rustup）只要 `cargo run`：不需要 `ci.py`，不需要 `../third_party`。
2. fork 的版本只寫在 `Cargo.toml`（和 `Cargo.lock`）一個地方。
3. 改 fork 的流程和現在差不多方便：一個指令把 fork 拉到本機、讓 machopo 用它，改完一個指令收回。
4. 第一次 build 抓的東西不比現在的 `ci.py third-party` 多。

不在範圍內：

- **`cargo test` 不靠 `../third_party`**：幾個測試讀 `../third_party/wpt` 的字型和 html5lib 的資料（`crates/layout`、`crates/html`、`crates/dom_js` 的測試）。`ci.py third-party` 留著，負責 WPT、Speedometer 和 Blink 的 perf tests；`test.py` 照舊先跑它。
- **從原始碼編 V8**（`ci.py v8`）的流程：還是在完整的 rusty_v8 checkout 裡做，只是那個 checkout 改由「要改 fork 時」的指令拉下來。
- **elise、sunaba**：已經走 crates.io，不變。
- **fork 本身的開發方式**（`machopo` branch、`README.machopo.md`、taffy 和 vello 的 `patches/`）：不變。

## 設計概要

**只用 machopo 的人**：

```sh
git clone https://github.com/machopo/machopo
cd machopo
cargo run          # 下載 fork 的原始碼（Cargo 的 git 依賴）和 prebuilt 的 V8，build、開視窗
```

跑測試和 benchmark 的人照舊先 `python3 scripts/ci.py third-party`（`test.py` 會自己跑），它只拉 WPT、Speedometer 和 Blink 的 perf tests。

**要改 fork 的人**（以 taffy 為例）：

```sh
python3 scripts/ci.py fork taffy        # clone 完整的 fork 到 ../third_party/taffy（在 machopo 釘的 commit），
                                        # 在上一層的 .cargo/config.toml 加 [patch]，machopo 改用這份 checkout
# ……在 ../third_party/taffy 的 machopo branch 上改、commit、push……
# 在 Cargo.toml 把 taffy 的 rev 改成新的 commit
python3 scripts/ci.py fork --off taffy  # 拿掉 [patch]，machopo 回到用 Cargo.toml 釘的 commit
```

`[patch]` 期間 `Cargo.lock` 會變，不 commit（和改 elise、sunaba 時一樣）。`ci.py fork rusty_v8` 把完整的 fork 切到精簡 commit 的來源 commit，拉下全部的子模組，之後才能 `ci.py v8` 從原始碼編；那份 checkout 沒有記下 prebuilt 的檔案，連結 prebuilt 時要設 `RUSTY_V8_MIRROR_TAG`（指令會說是哪一個）。

## 詳細設計

### 做之前用到 fork 的地方

2026-12-11 在 `main`（`98718f92`）上數，`rfcs/` 以外有 10 個檔案、29 行提到 `../third_party` 底下的 fork：`Cargo.toml`、`.cargo/config.toml`、`README.md`、`crates/bindings/build.rs`、`crates/bindings/soundness.md`、`docs/README.md`、`docs/architecture.md`、`docs/render-gaps.md`、`scripts/ci.py`、third-party 的 skill。

讀 `../third_party` 的腳本：

- `ci.py third-party`：同步全部（fork、WPT、Speedometer、Blink perf tests），檢查 taffy、vello 的 `patches/` 套在 `upstream_rev` 上等於 `rev`，檢查 rusty_v8 在 tag 之後沒改 V8 的部分。
- `test.py`：每個指令先跑 `ci.py third-party`；`mutate` 看 machopo 和 rusty_v8 兩個 checkout 有沒有未提交的變更。
- `sanity.py docs`：讀 `../third_party` 裡每份 `README.machopo.md`，檢查文件引用的路徑存在。
- `bench.py --against`：要求兩個版本的 `third_party.toml` 和 `.cargo/config.toml` 一樣（`scripts/bench/common.py` 的 `PIN_FILES`）。
- CI：`.github/actions/setup` 每個 job 都跑 `ci.py third-party`。

### taffy、vello、wasmtime：git 依賴

```toml
taffy = { git = "https://github.com/wusyong/taffy", rev = "6f90b06e…", default-features = false, features = [...] }
vello_cpu = { git = "https://github.com/wusyong/vello", rev = "57d3408f…", ... }
wasmtime = { version = "=50.0.1", git = "https://github.com/wusyong/wasmtime", rev = "ab018867…", features = ["gc-elise"] }
```

- `third_party.toml` 拿掉這三個的 `repository` 和 `rev`。taffy、vello 留下 `upstream` 和 `upstream_rev`（`patches/` 的檢查要用）；`ci.py` 的 patch 檢查改從 `Cargo.toml` 讀 `rev`（同一個 fork 的幾個依賴 `git` 和 `rev` 要一樣，不一樣時報錯）。有 `ci.py fork` 的 checkout 就在那裡檢查；沒有的話把釘的和上游的兩個 commit shallow 地抓進 `target/forks/<名稱>.git` 這個 bare repo 檢查，CI 照樣守住 patch 和 `rev` 一致。
- **wasmtime 的子模組**：Cargo 會遞迴抓 git 依賴的全部子模組（cargo book 的「Specifying Dependencies」，本機 1.99.1 的版本）。wasmtime 的三個子模組都是測試資料，其中 `wasi-testsuite` 在 GitHub 上是 244 MB（`gh api` 的 `size`，2026-12-11）。cargo book 的做法是在依賴的 `.gitmodules` 設 `submodule.<name>.update = none`：fork 多一個 commit 改 `.gitmodules`，fork 自己跑測試時用 `git submodule update --init --checkout`（`ci.py fork wasmtime` 幫忙跑）。
- **抓多少**（2026-12-11 在 Linux 上量，Cargo 1.99.1）：Cargo 對完整的 commit hash 只抓 `refs/commit/<rev>`，也就是那個 commit 和它的祖先，不抓其他 branch；不 shallow。三個 fork 的 `cargo fetch` 共 19 秒，`~/.cargo/git/db` 裡 wasmtime 162 MB（17,305 個 commit）、vello 15 MB、taffy 14 MB（GitHub 上 67 MB，其他 branch 的不抓），checkout 另外 93 MB、10 MB、40 MB。之後在 `~/.cargo/git/db` 裡增量更新。

### rusty_v8：精簡 crate 的 branch

用 prebuilt 的 V8 時，`v8` crate 需要的檔案（2026-12-11 讀 fork 的 `build.rs` 和 `src/`、跑 `cargo package --list`）：

| 部分 | 大小（未壓縮） | 用 prebuilt 時 |
| --- | --- | --- |
| `cargo package` 的全部內容 | 339 MB | — |
| `third_party/`（perfetto 121 MB、protobuf 44 MB、ICU 29 MB、llvm-libc 21 MB、libc++ 14 MB……） | 約 260 MB | 不用 |
| `v8/` | 74 MB | `bindings` 的 build script 讀其中 9 個檔案 |
| `src/`、`build.rs`、`Cargo.toml` | 約 1.6 MB | 要 |

prebuilt 的路徑上，`build.rs` 下載 `.a` 和產生好的 binding，`src/` 只用 `include!` 讀那個下載的 binding（`RUSTY_V8_SRC_BINDING_PATH`），不編 C++。

做法：

1. **fork 多一條 branch `machopo-crate`**，只由 workflow 寫入（已決定 2、8）。每個精簡 commit 是一個 `machopo` 的 commit 自己的檔案（不含子模組、`.github/` 和 `.gitmodules`；fork 的 `build.rs` 對 `.gn`、`BUILD.gn`、`src/binding.cc` 寫了 `rerun-if-changed`，所以照樣帶著），加上 `bindings` 的 build script 讀的 9 個 V8 檔案（fork 的 `machopo/crate-v8-files.txt`，取來源 commit 記錄的子模組 commit 裡的版本），和記下搭配哪個 release 的 `machopo-prebuilt-tag`（已決定 9）。沒有 `.gitmodules`，所以 Cargo 沒有子模組可抓。第一個精簡 commit 179 個檔案、2,309 KiB。
2. **fork 的 `machopo/make_crate.py` 和 `machopo-crate.yml`**：輸入來源 commit 和 release 的 tag；檢查來源 commit 是 tag 的後代、從 tag 到來源只改了 prebuilt 不含的東西（`.rs`、`.md`、`.github/`、`machopo/`、`.gitignore`、`gen/*.sum`），改到別的就拒絕，除非給了人確認過 library 不變的理由（`--prebuilt-unchanged`，已決定 11）；用暫時的 index 在 `machopo-crate` 上疊一個 commit（parent 是上一個精簡 commit，和 `machopo` 的歷史不相連；同樣的 tree 不另做），message 寫 `Source:`、`Prebuilt:`（和給了的理由），打 tag `machopo-crate-<來源 commit 的前 12 碼>`；用 release 的 prebuilt `cargo check` 一次，再 push branch 和 tag。`machopo-release.yml` 發完 prebuilt 對 release 的 commit 呼叫它；只改 Rust 時手動觸發（fork 的預設分支因此是 `machopo`，已決定 12）。
3. **fork 的 `Cargo.toml` 加 `links = "v8"`，`build.rs` 印出 `cargo:root`，沒有設 `RUSTY_V8_MIRROR_TAG` 時讀 `machopo-prebuilt-tag`**。
4. **machopo**：`v8 = { version = "=152.2.0", git = "https://github.com/wusyong/rusty_v8", rev = "<精簡 commit>", features = [...] }`。`.cargo/config.toml` 只留 `RUSTY_V8_MIRROR`。
5. **`bindings` 的 build script** 從 `DEP_V8_ROOT` 找 V8 的原始碼（已決定 7）；`MACHOPO_V8_CRATE_DIR` 照舊可以蓋過。
6. **`third_party.toml` 拿掉 rusty_v8**，`ci.py` 的「tag 之後沒改 V8 的部分」檢查搬到 `make_crate.py`。
7. **UA 的 Chrome 版本**：`browser` 原本在編譯時讀 `.cargo/config.toml` 的 `RUSTY_V8_MIRROR_TAG`（`env!`）；Browser 不連結 V8，改成 `user_agent.rs` 的常數，測試檢查它和 workspace 的 `v8` 的主版本一樣。

fork 本身（不含子模組）在 GitHub 上 4.8 MB，就算 Cargo 抓到整個 repo 的歷史也不大。V8（`wusyong/v8`）是 967 MB，這是現在 `ci.py third-party` 用 shallow clone 避開的部分。

### 改 fork 時：`ci.py fork`

- `ci.py fork <名稱>`：
  - 沒有 checkout 時，clone 完整的 fork 到 `../third_party` 底下（不 shallow：要在上面開發）的 `machopo` 分支，分支超過 machopo 釘的 commit（從 `Cargo.toml` 讀）時切到釘的；已有的 shallow checkout 補完整的歷史，不移動。rusty_v8 的「釘的 commit」是精簡 commit 的 `Source:`。
  - rusty_v8 連同全部的子模組（遞迴；`.gitmodules` 寫 `update = none` 的不拉，例如只有 Windows 用的 `tools/win`），並說出要設的 `RUSTY_V8_MIRROR_TAG`；wasmtime 連同三個測試子模組（`--checkout`）。
  - 在 machopo 上一層的 `.cargo/config.toml` 加 `[patch."<fork 的 URL>"]`，指向 checkout 裡的 crate。上一層的設定也作用在同一個目錄裡的其他 machopo checkout，和 README 對 elise、sunaba 的說明一樣。
- `ci.py fork --off <名稱>`：拿掉那幾行 `[patch]`，checkout 留著。
- `ci.py fork`（不帶名稱）：列出哪些 fork 正被 patch，以及 checkout 和 `Cargo.toml` 釘的 commit 差多少。
- 已經有 checkout、上面有自己的工作時不動它，照 `ci.py third-party` 現在的規則說出來。

### 其他跟著改的地方

- **`ci.py third-party`**：只同步 WPT、Speedometer 和 Blink 的 perf tests。`../third_party` 裡已經有的 fork checkout 不再同步（那是開發用的，由 `ci.py fork` 管）。
- **`test.py`**：記錄失敗用的 rusty_v8 的 commit，沒有 `ci.py fork rusty_v8` 時是 `Cargo.toml` 釘的精簡 commit。
- **`sanity.py docs`**：fork 的 `README.machopo.md` 只在 checkout 存在時讀；文件提到的 fork checkout 裡的路徑，checkout 不在時不檢查、在的時候照樣檢查。文件只是指向 fork 的地方改寫 fork 的 GitHub 網址；講本機開發步驟的地方留 `../third_party` 底下的路徑（`ci.py fork` 放 checkout 的地方）。
- **`bench.py --against`**：fork 的版本跟著各自的 `Cargo.toml` 走，`PIN_FILES` 只剩 `third_party.toml`。
- **`ci.py v8`**：rusty_v8 沒有 `ci.py fork` 進來時不編（Cargo 拿的精簡 commit 沒有 V8 的原始碼）。
- **CI**：setup 的 `ci.py third-party` 不再拉 fork，多一個跳過它的輸入；`lint` job 先跑 fmt 和 clippy 再同步（已決定 10）。
- **文件**：`README.md`（怎麼 build、`../third_party` 的配置、改 fork 的流程）、`CLAUDE.md` 的「第三方的 fork」、third-party 的 skill、`docs/README.md` 的「其他會牽動文件的變更」、各 fork 的 `README.machopo.md`。

### 測試

- **從零開始 build**：用空的 `CARGO_HOME`、沒有 `../third_party` 的目錄 clone machopo，`cargo build` 成功。量第一次抓了多少、花多久，和 `ci.py third-party` 比。CI 的 `lint` job 在同步 `../third_party` 之前跑 clippy，守住「不需要 `../third_party` 就能 build」。
- **`ci.py fork` 的單元測試**：寫入和拿掉 `[patch]`（已有其他設定、已有 elise 的 `[patch.crates-io]`、重複執行）、從 `Cargo.toml` 讀釘的 commit、精簡 commit 的 `Source:`、子模組、checkout 和釘的 commit 的關係。照 `scripts/ci_patches_test.py` 的寫法。
- **`make_crate.py` 的單元測試**（fork 的 `machopo/make_crate_test.py`）：在測試裡建的小 repo 上檢查精簡 commit 的內容、拒絕的情況和 branch 的歷史。
- **patch 之後真的用本機的 checkout**：`ci.py fork taffy` 之後在 checkout 裡改一行，`cargo build -p layout` 看得到它（手動確認，寫進 `progress.md`）。
- **`bindings` 的 build script**：在精簡 crate 裡找得到 V8 的檔案；清單少一個檔案時 build 失敗（mutation test）。
- **fork 的 workflow**：產生的精簡 commit 在乾淨的機器上能 build machopo（workflow 自己最後一步 build 一次）。

### 分階段

1. **taffy、vello、wasmtime 改成 git 依賴，加上 `ci.py fork`**：wasmtime fork 的 `.gitmodules`；`third_party.toml` 和 `ci.py` 的 patch 檢查；`ci.py third-party` 不再同步這三個；`sanity.py docs`；文件。量 Cargo 對 rev 抓多少。
2. **rusty_v8 的精簡 crate**：fork 的 `machopo-crate` branch 和 workflow；`bindings` 的 build script；machopo 的 `v8` 改成 git 依賴；`ci.py` 拿掉 rusty_v8 的同步和 tag 的檢查；`ci.py fork rusty_v8` 和 `ci.py v8` 的配合；`bench.py --against` 的 `PIN_FILES`；CI 的 `lint` job 的順序；文件。

每個階段做完，新 checkout 的 `cargo run` 就少一個要先同步的 fork；第二階段做完才達成目標 1。

## 缺點

- **第一次 build 要抓 fork 從 pin 往回的完整歷史**（Cargo 穩定版不 shallow）：量到三個 fork 共約 190 MB（wasmtime 162 MB），比 `ci.py third-party` 的 shallow clone 多（那時 `../third_party` 裡三個 checkout 連工作目錄共約 180 MB）。不再抓 V8 之後，佔的磁碟比以前少，第一次下載的 git 資料卻多了約 120 MB（約 190 MB 對約 72 MB：wasmtime 的完整歷史就有 162 MB，shallow 時是 28 MB；`progress.md` 的驗收）。之後的更新是增量的。
- **fork 多一條由 workflow 寫的 branch**，和一個要維護的檔案清單（精簡 crate 帶哪些 V8 檔案；`bindings` 讀的檔案不在清單上時 machopo 的 build 失敗）。fork 的預設分支是 `machopo`，首頁不再顯示上游的 `main`。
- **wasmtime 的 fork 改 `.gitmodules`**，和上游 rebase 時可能衝突（一行的設定）。
- **改 fork 要多一步**（`ci.py fork <名稱>`），而且 `[patch]` 期間 `Cargo.lock` 會變、不能 commit。
- **rusty_v8 的 Rust 在 tag 之後改了、V8 沒改**的情況，原本直接改 `third_party.toml` 的 `rev`；現在要手動跑 fork 的 workflow 產生一個精簡 commit（幾分鐘）。
- **`ci.py fork rusty_v8` 的 checkout 沒有 `machopo-prebuilt-tag`**：連結 prebuilt 時要自己設 `RUSTY_V8_MIRROR_TAG`。
- **UA 的 Chrome 版本是常數**：升級 V8 時要跟著改（測試會檢查）。

## 理由和其他做法

**fork 怎麼給 Cargo**：

| 做法 | 第一次 build | 改 fork | 缺點 |
| --- | --- | --- | --- |
| **A. git 依賴釘 `rev`，改 fork 時 `[patch]` 指到本機**（已決定 1） | `cargo run` 就好 | `ci.py fork` 拉下來、patch | 抓完整歷史；patch 期間 `Cargo.lock` 會變 |
| B. 維持 `path`（現狀） | 要先 `ci.py third-party` | 直接改 checkout | 這份 RFC 要解決的問題 |
| C. 把 fork 的原始碼 vendor 進 machopo | `cargo run` 就好 | 改了要同步回 fork，兩份原始碼 | repo 變大；fork 和 machopo 兩邊要對齊 |
| D. 全部改名發到 crates.io | 最小的下載 | 要發版才能用 | 每次改 fork 都要人去 publish，發了不能刪；rusty_v8 的 tag 在 2026-11-26 到 12-08 之間動了 8 次 |

**rusty_v8 的精簡 crate 放哪裡**：

| 做法 | 第一次 build 抓多少 | 多出來的流程 | 缺點 |
| --- | --- | --- | --- |
| **A. 同一個 fork 的 `machopo-crate` branch，workflow 產生**（已決定 2） | 幾 MB | fork 的 release workflow 多一步 | fork 多一條 branch、一種 tag |
| B. 另一個 repo（例如 `wusyong/rusty_v8-crate`） | 幾 MB | 同上，加上跨 repo 推送的權限 | 多一個 repo；prebuilt 和精簡 commit 分在兩個地方 |
| C. 改名發到 crates.io（約 2 MB，在 10 MB 上限內） | 最小 | 每次發 prebuilt 都要人去 publish | 約三天一次、發了不能刪 |
| D. 整個 fork 當 git 依賴，`.gitmodules` 除了 `v8` 都設 `update = none` | V8 的完整歷史（`wusyong/v8` 967 MB） | 幾乎沒有 | 比現在的 shallow clone 慢得多 |

**wasmtime 的子模組**：A. fork 的 `.gitmodules` 設 `update = none`（已決定 3）；B. 讓 Cargo 抓（多 244 MB 的 `wasi-testsuite`）；C. 也做成精簡 branch（wasmtime 是幾十個 crate 的 workspace，`wasmtime` 和 `wasmtime-wasi` 用到其中很多，清單難維護）。

**釘的 commit 寫在哪裡**：A. 只在 `Cargo.toml`/`Cargo.lock`，`third_party.toml` 只留 Cargo 不管的專案和 `upstream_rev`（已決定 4）；B. 兩邊都寫，`sanity.py` 檢查一致（多一個要同步的地方）。

不做的話：新的 checkout 照舊要先跑 `ci.py third-party`，fork 的版本照舊分在兩個檔案。

## 先例

以下憑記憶，這次沒有讀它們的原始碼或設定：

- **Chromium**：所有依賴用 `DEPS` 釘版本，build 前一定要 `gclient sync`，和 machopo 現在的做法一樣。
- **Firefox**：Rust 的依賴 vendor 進 repo（`third_party/rust`），fork 在 `Cargo.toml` 用 git 加 `[patch]`，build 不需要網路。
- **Servo**：fork（`mozjs`、stylo 等）是 Cargo 的 git 依賴，本機要改時用 `[patch]` 指到 path；SpiderMonkey 可以下載預先編好的 archive。最接近這份 RFC。
- **Deno**：用 crates.io 上的 `v8` crate 加上 rusty_v8 發的 prebuilt。那個 crate 為了也能從原始碼編，帶著 V8 和 Chromium 的依賴（上面量到未壓縮 339 MB）；這份 RFC 的精簡 crate 只支援 prebuilt，從原始碼編改在完整的 fork 裡做。

## 已決定的事項

2026-12-11 確認：

1. **fork 改成 Cargo 的 git 依賴，在 `Cargo.toml` 釘 `rev`；改 fork 時用 `ci.py fork` 拉到本機、`[patch]` 指過去**（「fork 怎麼給 Cargo」的 A）。不維持 `path`（B，要先同步）；不 vendor 進 machopo（C，兩份原始碼）；不發到 crates.io（D，每次改 fork 都要人去 publish，發了不能刪）。
2. **rusty_v8 給 Cargo 的是同一個 fork 的 `machopo-crate` branch 上、由 fork 的 release workflow 產生的精簡 commit**（「rusty_v8 的精簡 crate 放哪裡」的 A）。不另開 repo（B，多一個 repo、跨 repo 的權限）；不發到 crates.io（C，約三天一次要人 publish）；不把整個 fork 當 git 依賴（D，要抓 V8 的完整歷史）。
3. **wasmtime fork 的 `.gitmodules` 把三個測試子模組設成 `update = none`**（A）。不讓 Cargo 抓（B，多 244 MB）；不做精簡 branch（C，wasmtime 用到的 crate 太多，清單難維護）。
4. **fork 釘的 commit 只寫在 `Cargo.toml` 和 `Cargo.lock`**；`third_party.toml` 只留 Cargo 不管的專案（WPT、Speedometer、Blink 的 perf tests）和 taffy、vello 的 `upstream`、`upstream_rev`（A）。不兩邊都寫（B，多一個要同步的地方）。
5. **文件指向 fork 的寫法**（2026-12-11）：文件只是指向 fork 的地方寫 fork 的 GitHub 網址；講本機開發步驟的地方留 `../third_party` 底下的路徑（`ci.py fork` 放 checkout 的地方），`sanity.py docs` 只檢查存在的 checkout 裡的路徑。不全部改成網址：開發步驟的指令（`git -C ../third_party/...`）用網址寫不出來。
6. **taffy 和 vello 的 `README.machopo.md` 等下一次 rebase 到上游時再改**（2026-12-11）：它們還寫著在 machopo 改 `third_party.toml` 的 `rev`。README 是 fork 上最後一個 commit，現在改要重寫 fork 的歷史（舊頂端打 tag、force push）、重新匯出 patch、改 `rev`；rebase 時本來就要做這些。
7. **`bindings` 的 build script 從 `DEP_V8_ROOT` 找 V8 的原始碼**（2026-12-11，第二階段）：fork 的 `Cargo.toml` 加 `links = "v8"`，`build.rs` 印出自己的目錄。git 依賴、`[patch]` 到本機的 checkout 和 `MACHOPO_V8_CRATE_DIR` 走同一條路，`bindings` 解析 `Cargo.toml` 和搜尋 registry 的程式拿掉。不從 `Cargo.lock` 去 `~/.cargo/git/checkouts` 找（依賴 Cargo 沒寫成文件的目錄配置）；不把檢查搬進 fork（soundness 的檢查會分在兩個 repo）。
8. **精簡 commit 由 fork 的新 workflow `machopo-crate.yml` 產生**（2026-12-11，第二階段）：輸入來源 commit 和它用的 prebuilt tag，檢查從 tag 到來源 commit 只改了 prebuilt 不含的東西（`ci.py` 現在的檢查搬過去），複製檔案、在 `machopo-crate` 上疊 commit、打 tag，用 prebuilt 編一次確認。`machopo-release` 發完 prebuilt 呼叫它；只改 Rust 時手動觸發。精簡 commit 另外帶 `.gn`、`BUILD.gn` 和 `src/binding.cc`：fork 的 `build.rs` 對它們寫了 `rerun-if-changed`。不每次都發 prebuilt（只改 Rust 也多約 40 分鐘的 CI）；不在本機產生（容易忘，環境每台不一樣）。
9. **prebuilt 的 tag 寫在精簡 commit 裡**（2026-12-11，第二階段）：精簡 commit 帶一個記下 tag 的檔案，fork 的 `build.rs` 在沒有設 `RUSTY_V8_MIRROR_TAG` 時讀它；machopo 的 `.cargo/config.toml` 只留 `RUSTY_V8_MIRROR`。釘了 `rev` 就釘了 prebuilt，Rust 這一側和連結的 V8 不會對不上。不照舊寫在 `.cargo/config.toml`（兩個 pin 要靠檢查對齊，對不上時可能是記憶體錯誤）。
10. **CI 的 `lint` job 不先同步 `../third_party` 就跑 fmt 和 clippy**（2026-12-11，第二階段）：clippy 跑每個 build script（下載 prebuilt、`bindings` 讀 V8 的檔案），守住「不需要 `../third_party` 就能 build」，之後才同步、跑 `sanity.py`。不另開一個 build 的 job（每次 push 多一次 build）；不只在 nightly 守（壞了隔天才知道）。
11. **改到 prebuilt 的檔案、但人確認過 library 不變時，照樣用舊的 release 做精簡 commit**（2026-12-11，第二階段，使用者）：`make_crate.py` 的 `--prebuilt-unchanged <理由>`（workflow 的 `prebuilt-unchanged`），理由寫進精簡 commit 的訊息。第一個精簡 commit 就是這樣：fork 在 `-37` 之後只有 `Cargo.toml` 多了 `links = "v8"`，它不改編出來的 V8，所以用 `-37` 的 prebuilt，不發 `-38`（已經開始的 `-38` 的 release 取消了）。不選放寬自動的規則（例如 `Cargo.toml` 只改某些欄位時放行）：要另外維護一份哪些欄位不影響 V8 的判斷，而這種情況很少；也不選每次都發 release（三個平台多跑一兩個小時，結果一樣）。
12. **fork 的預設分支改成 `machopo`**（2026-12-11，第二階段，使用者）：GitHub 只讓預設分支上有的 workflow 手動觸發，只改 Rust 時手動跑 `machopo-crate.yml` 需要它。代價是 fork 的首頁不再顯示上游的 `main`。不選拿掉手動那條路、每次都發 release。
13. **第一次 build 多下載約 120 MB 的 git 資料，接受**（2026-12-11，收尾，使用者）：驗收時量到磁碟比以前少（約 336 MB 對約 420 MB），下載卻多（git 資料約 190 MB 對約 72 MB），因為 Cargo 不 shallow，wasmtime 的完整歷史就有 162 MB（`progress.md` 的驗收）。只有第一次，之後是增量的，換來新的 checkout 只要 `cargo build`。不把 wasmtime 也做成精簡 commit（已決定 3 的 C，清單難維護）。

## 待決定

無。

## 之後的可能

- **`cargo test` 也不需要 `../third_party`**：測試用到的 WPT 字型和 html5lib 資料不多，可以放進 machopo 的 repo，或讓測試在 WPT 不在時跳過。
- **taffy、vello 改回上游的 crates.io 版本**：fork 上的 commit 都送進上游、上游發版之後。

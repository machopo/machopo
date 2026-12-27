---
name: machopo-third-party
description: >-
  修改或升級 `../third_party/` 的 fork（`rusty_v8`、`taffy`、`vello`、`wasmtime`）、FFmpeg（`grempreg`）、
  WPT、獨立專案 `elise` / `sunaba`，或調整 `third_party.toml` 與 Rust toolchain 版本時使用。
---

# 第三方 Fork、獨立專案與 Toolchain 管理

動手前先讀 `README.md`、對應 fork 的 `README.machopo.md`，以及 `docs/README.md` 的「其他會牽動文件的變更」。

## 共用原則

- **改 fork 要盡量小**：程式裡用 `machopo:` 註解標出來，並記在該 fork 的 `README.machopo.md` 的「Local modifications」。fork 用自己 `rust-toolchain.toml` 釘住的版本也要能編（有釘的話）。
- **不要對上游開 issue、PR 或留言**（rusty_v8、taffy、vello、web-platform-tests、html5ever……）：要回報的事先在本地寫好草稿給人審核。
- **怎麼在本機改 fork**：rusty_v8、taffy、vello、wasmtime 是 Cargo 的 git 依賴，平常沒有 checkout。要改時 `python3 scripts/ci.py fork <名稱>`：完整 clone 到 `../third_party` 底下，並在 repo 上一層的 `.cargo/config.toml` 寫 `[patch]` 讓 machopo 用它（這段期間 `Cargo.lock` 的變動**不要 commit**）；改完 `python3 scripts/ci.py fork --off <名稱>`。不帶名稱的 `ci.py fork` 列出哪些 fork 正被 patch。
- **更新 pin 與 push 順序**：fork 每多一個 commit（只改 `README.machopo.md` 的也算），在同一次改動裡更新 machopo 的 pin：`Cargo.toml` 裡那個 fork 每個依賴的 `rev`（和 `Cargo.lock`）；rusty_v8 釘的是 fork 的 CI 從 `machopo` 的 commit 做出的精簡 commit（`machopo-crate` 分支），要等它做好。**先 push fork、再 push machopo**：Cargo 只抓得到 push 過的 commit，`python3 scripts/ci.py patches --check`（CI 的 `lint` job）也會檢查 patch 和 pin 是否對得上。
- **`../third_party/wpt` 是上游原樣，不要改它**：要跑哪些測試、預期結果、怎麼換 commit 都在 `tests/wpt/`（見 `tests/wpt/README.md`）。

## `taffy`、`vello`

- 緊跟上游 `main`，上游優先：fork 上每個 commit 只做一件事、帶 fork 自己的測試，寫成可以直接送上游的樣子，並在 `README.machopo.md` 的「Local modifications」標明上游狀態（只在 fork 的寫理由）。`README.machopo.md` 是最後一個、只改它的 commit。
- 每個 commit 對應 `patches/<名稱>/` 底下的一個 patch：fork 多 commit 時更新 `Cargo.toml` 的 `rev`（rebase 到上游新 commit 時連同 `third_party.toml` 的 `upstream_rev`），再用 `python3 scripts/ci.py patches <名稱>` 從 `ci.py fork` 的 checkout 匯出；`ci.py patches --check` 會檢查 patch 套在 `upstream_rev` 上是否與 `rev` 一致（沒有 checkout 時在暫時的 bare repo 裡 shallow 抓這兩個 commit 檢查）。
- rebase 之前在舊頂端打 tag（`machopo-<日期>`），確保 machopo 舊 commit 釘的 rev 拿得到：Cargo 照 `rev` 抓 commit，rebase 掉、沒有 tag 的 commit GitHub 不一定給。
- 修改時跑 fork 自己的測試（其 `README.machopo.md` 的「Tests」）和 machopo 相關測試。
- 升級 `vello` 時若 `raster` 的 `upstream_*` 測試失敗，表示上游已補上功能：照 `docs/render-gaps.md` 拿掉 playback 裡補的那段。
- `taffy` 沒有釘 toolchain，平常以 machopo 的版本編；要送上游的修改須守住 taffy 的 `rust-version`，送出前用該版本確認。

## `rusty_v8`

- 用 `python3 scripts/ci.py fork rusty_v8` 拉下 fork（連同 V8 和 Chromium 的 submodule，幾 GB）在本機改；checkout 沒有精簡 commit 的 `machopo-prebuilt-tag`，build 時設它說的 `RUSTY_V8_MIRROR_TAG`。
- 改了 `rusty_v8` 的 C++（如 `src/binding.cc`）或 V8 設定，要重編 V8（`python3 scripts/ci.py v8`：第一次約 40 分鐘，之後增量），並通知其他人共用 artifact（`../third_party/rusty_v8_artifacts`）會跟著換。只改 Rust 部分不用重編，也不用發 release：在 fork 的 Actions 手動跑 `machopo-crate.yml` 做精簡 commit。
- `bindings` 開始讀 V8 的新檔案時，先加進 fork 的 `machopo/crate-v8-files.txt`（精簡 commit 只帶這些）。
- 每天的 CI 的 `v8-release` 失敗就是連結的 V8 落後超過一個月：照 `docs/README.md` 的「升級 V8」做；發 release 的步驟也在那裡。

## `grempreg`（FFmpeg）

- 不是 Cargo 的依賴：`media_ffmpeg` 的 `build.rs` 下載它的 release，tag 和雜湊在 `crates/media_ffmpeg/grempreg.txt`，只用 `python3 scripts/ci.py ffmpeg <tag>` 改。`ci.py fork` 不管它，要改時自己 clone，編好的用 `GREMPREG_DIR` 指過去。
- 每天的 CI 的 `ffmpeg-release` 失敗就是 FFmpeg 出了新的修正版：照 `docs/README.md` 的「升級 FFmpeg」做。

## `mangle`（ANGLE）

- 和 `grempreg` 同一種做法：`gl_angle` 的 `build.rs` 下載它的 release，tag 和雜湊在 `crates/gl_angle/mangle.txt`，只用 `python3 scripts/ci.py angle <tag>` 改；要改時自己 clone，編好的用 `MANGLE_DIR` 指過去。
- 每天的 CI 的 `angle-release` 失敗就是連結的 ANGLE 落後超過一個月：照 `docs/README.md` 的「升級 ANGLE」做。

## `elise` 與 `sunaba`（machopo 獨立專案）

兩者都不是 fork，machopo（以及 `wasmtime` fork 對 `elise`）一律用它們在 crates.io 的 release（由 `Cargo.lock` 釘住，不在 `third_party.toml`）。**發布由人做**。

### 本機開發與試用流程

1. 在各自 repo 的 `main` 上修改（`elise`：`https://github.com/wusyong/elise`；`sunaba`：`https://github.com/wusyong/sunaba`），照各自的 docs/contributing.md 執行測試與檢查：
   - `elise`：`cargo test --workspace`、`scripts/sanity.py`、改到部分的 `scripts/test.py`（models、fuzz、verus、miri）；測試缺口記在它的 docs/testing.md。
   - `sunaba`：在改到的每個 OS 跑 `cargo test`、clippy（帶與不帶預設 feature）、`cargo fmt --check`、`scripts/sanity.py`，push 後等三平台 CI 通過；測試缺口記在它的 docs/testing.md。
2. 發 release 前要在 machopo 裡試，照 `docs/README.md` 的「改 elise 或 sunaba」在上一層 `.cargo/config.toml` 用 `[patch.crates-io]` 指向旁邊 checkout（`elise` 須同時 patch `elise` 和 `elise-derive`，machopo 與 wasmtime fork 一起換）；此時 `Cargo.lock` 的變動**不要 commit**。
3. 弄壞它的 mutation test 照樣寫在 machopo 的 RFC 裡，用 `test.py mutate`（patch 到 checkout 時，`file` 寫 checkout 底下路徑，`test` 用 `cargo test --manifest-path` 指過去或用 machopo 測試）。
4. 發版後（不相容改動升 `0.x` 第二位，同時改 workspace `Cargo.toml`；`elise-derive` 與 `elise` 同版且先發 `elise-derive`；`elise` 升第二位時連同 wasmtime fork 裡 `wasmtime` crate 的 `Cargo.toml` 一起改，push fork 後更新 machopo `Cargo.toml` 的 wasmtime `rev`），拿掉 `[patch.crates-io]`、執行 `cargo update -p <名稱>`，將 `Cargo.lock` 與用到新版的改動一起 commit。
5. renderer 的 sandbox policy 照舊在 machopo 的 `shell`（`renderer_sandbox`）改，再跑 `renderer_sandbox_*` 和 `ipc` 測試。

## `wasmtime`

- 改 `wasmtime` fork 或改 `elise` 的 `raw`（fork 接 elise 的那一層）時，必須跑 fork 的測試（其 `README.machopo.md` 的「Tests」：`cargo test --features gc-elise --test all elise::`、`python3 machopo/elise_tests.py` 與 clippy）：machopo 的 CI 不跑它們，上游 GC / spec / fuzz 測試只有這裡看得到。

## Toolchain 版本

- Toolchain 釘在 `rust-toolchain.toml`，和 workspace 的 `rust-version` 一起改；`elise` 與 `sunaba` 釘同樣的版本一起改（`elise` 的 compile-fail 預期輸出要重新產生並確認錯誤種類沒變，見 `docs/README.md` 的「其他會牽動文件的變更」）。

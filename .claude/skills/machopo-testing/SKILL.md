---
name: machopo-testing
description: >-
  撰寫或執行 machopo 的測試、mutation test、WPT、wdspec、reftest、情境測試（scenarios）、
  sanity 檢查，或排查不穩定測試（flaky test）時使用。
---

# 測試、情境、WPT 與 Mutation Test

動手寫測試或跑測試前，先看 `docs/testing.md`（測試種類與跑法、避開不穩定、CI、mutation test）與 `docs/test-gaps.md`（測試守不住的地方）。

## 選擇測試種類

- **在視窗裡看得到的行為寫成情境**（`tests/scenarios/`），不要請人開視窗確認；情境做不到的（輸入法、剪貼簿、游標、外觀）才請人看。做法見 `docs/README.md` 的「完成一步時」第 5 步。
- **畫面和網頁平台的行為先找 WPT**：已經有測試的加進 `tests/wpt/include.txt`、確認通過，不另外寫 reftest；WPT 沒有或只部分涵蓋時才寫 `tests/reftests/` 的 reftest（`docs/testing.md` 的「測試的種類」最後）。
- **新的整合測試是那個 crate 的 tests/it/ 的模組**（加一個檔案、在 `main.rs` 加一行 `mod`），不直接放在 `tests/` 底下：那會多一個要重新 link 的 binary（`docs/testing.md` 的「測試的種類」；`sanity.py tests` 檢查）。
- **寫會等、會看先後、會和別的測試搶資源的測試前**，先看 `docs/testing.md` 的「寫測試時避開不穩定」：假設機器很忙，等條件不等時間，「還沒發生」用因果擋住，不靠時間差。
- **不穩定的測試不要用重跑蓋過去**：找出原因，寫進對應 RFC 的 `progress.md` 的「做過的檢查」。WPT 的查過、一時修不好的，在 `.ini` 標成 known intermittent 並附註解（`docs/testing.md` 的「工具和跑法」）。結果要看 GC 什麼時候標的新測試，交審核前照 CI 的跑法重複跑上千次（同一節）。

## Mutation test

- 新的行為都要有測試，並且**跑 mutation test**：弄壞實作，確認有測試失敗；沒抓到的要補測試，或說明為什麼是等價的。
- 用 `python3 scripts/test.py mutate <spec>` 跑（先確認原本的程式通過、跑完還原檔案），做法見 `docs/testing.md` 的「Mutation test」。
- **跑 mutation test 期間實作檔案會暫時被改壞**：開始前先告訴對方不要 stage 或 commit，跑完確認檔案都還原了。
- 結果寫進對應 RFC 的 `progress.md` 的「做過的檢查」（`docs/README.md` 的「完成一步時」）。補不了測試、只能靠審查或手動確認的，記進 `docs/test-gaps.md`，寫明之後怎麼處理。

## 本機 vs. CI 要跑什麼

**整套測試由 CI 跑**：每天跑 `test.py` 的 `wdspec`、`reftest`、`scenarios`、`matrix`、`fuzz`、`browser fuzz`、`media_ffmpeg fuzz` 和 `cargo test --workspace`。WPT 不在 CI 上：它看的是覆蓋率，整個上游的 WPT 每天在專案自己的機器上跑（machopo.org），改動相關的 WPT 目錄由做改動的人在本機跑，沒跑到的目錄退步了沒有東西會告訴你。做 RFC 時本機只跑與改動相關的部分，**不跑 `matrix`、`fuzz`、`wdspec` 和整套 `wpt`**；要重現 CI 失敗時才跑那一項。merge 不等 CI，CI 壞掉看到就修。

### 完成一段工作前

跑改到的 crate 的測試和 sanity 檢查：

```sh
cargo test -p <crate>                       # 改到的 crate（一個或幾個）；整個 workspace 在階段做完時跑
python3 scripts/sanity.py deps              # V8 只在 bindings、dom_js
python3 scripts/sanity.py spans             # span 用 trace_event 的 macro（沒開 trace 時不建）
python3 scripts/sanity.py boundary          # renderer 守住 process 的邊界
python3 scripts/sanity.py tla               # TLA+ 模型描述的程式改了，模型也看過（--update）
python3 scripts/sanity.py unsafe            # unsafe 只在 bindings、ipc、viz_platform、media_ffmpeg、media_platform、gl_angle、allocator
python3 scripts/sanity.py tests             # 每個 crate 的整合測試是一個 binary（tests/it/）
python3 scripts/sanity.py numerics          # 整數運算寫明溢位時怎麼辦（crates/base/README.md）
python3 scripts/sanity.py docs              # 改了文件時
```

### 整個階段做完時（跑一次）

RFC「分階段」的一個完整階段做完（例如第 4 階段分成 4a、4b、4c，三段都做完）才跑一次；實作、mutation test 和中間段落期間不跑，跑到的問題在該階段最後一個 commit 修好：

```sh
cargo test --workspace                      # 不含 reftest、情境和 WPT；連結 release 的 V8
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
```

### 依改動範圍加跑的項目

- **WPT / reftest / scenarios 只跑改到的部分**（`cargo test --workspace` 跳過情境，reftest 和 WPT 不在 `cargo test` 裡）：
  - 改了 style、layout、文字、paint、raster → 跑相關的 `python3 scripts/test.py reftest <路徑>` 與 `python3 scripts/test.py wpt <目錄>`。
  - 改了 machopo 自己的 reftest 或其 expectations → 跑那幾份 `test.py reftest`。
  - 寫了或改了情境 → 跑 `python3 scripts/test.py scenarios <名稱>`。
  - 改了 DOM API、WPT 清單或預期結果 → 跑相關目錄的 `test.py wpt`（要更新預期時用 `MACHOPO_UPDATE_EXPECTATIONS` 跑那幾個）。
- **真視窗情境（`python3 scripts/test.py scenarios --window`）**：只在動到視窗那一層，或 RFC 與階段驗收時跑（其他時候等使用者要求）；需顯示器和 GPU，跑完看 `target/automation-results/` 截圖。視窗層包括：
  - `crates/shell/src/window.rs`、`crates/shell/src/browser_window.rs`、`crates/shell/src/automation.rs`、`crates/shell/src/windowless.rs`、`crates/shell/src/scenario.rs`
  - `viz` 的 `WgpuRenderer` 與 Viz thread
- **WebDriver / automation pipe**：改了 `crates/driver`、`shell` 的 `automation_pipe` / `automation_session`、`protocol::automation` 或 `tests/wpt/wptrunner_machopo/` 時，用 `python3 scripts/test.py wpt` 跑一個小目錄確認整條路沒壞。`python3 scripts/test.py wdspec` 本機只在改了 wdspec 清單或預期結果時跑那幾個。
- **process 邊界的壓力測試（`python3 scripts/test.py boundary`）**：不在 CI 上。動到 Browser 和 renderer 之間的東西（`protocol`、`ipc`、`browser` 收 renderer 訊息和轉送內容的程式、loader、`net`）時，每個階段做完跑整套（`ci` profile，第一次要編一陣子），再跑 `--explore 20`（新的 seed 的隨機動作，結果不一樣的 seed 留成情境）；改到 Browser 收 renderer 訊息的程式時，跑相關的情境。結果和每個情境的預期比：非預期的通過要在同一個改動裡更新那個情境的預期；新的情境先用 `--browser chrome` 確認在 Chrome 上過。格式見 `tests/boundary/README.md`。
- **真的播放器（`python3 scripts/test.py players`）**：不在 CI 上，約一分鐘，要 `ffmpeg`。改到 `MediaSource`（`media` 的 `chunk_demuxer`、`dom` 的 `media_source`）、`<video>` 的播放流程或解碼器時跑；改了真的顯示卡解碼器時再加 `--gpu-decode`。
- **GC 的 `matrix` / `fuzz`**：由 CI 跑，動到 GC 的 RFC 也不在本機跑；merge 後在 Actions 網頁手動開始 `nightly.yml`（選 `gc`）。本機重現時用 debug V8（帶 DCHECK）和獨立目錄 `target/v8-debug`（`fuzz` 用 `--iterations 20`）。

## 環境與清理

- **長時間指令**：macOS 在前面加 `caffeinate -i`（休眠會讓 monotonic clock 不前進）；Windows 在電源設定暫時關掉睡眠。
- **一份 RFC 做完、merge 回 `main` 後跑 `cargo clean`**（`docs/README.md` 的「一份 RFC 做完時」）：清掉 `target/` 累積的舊 `.o` / 執行檔與 `.pdb`（原因見 `docs/testing.md` 的「工具和跑法」）。它會刪掉整個 `target/`（含 `test.py mutate` 的原檔），不要和 cargo 或 `test.py` 同時跑。
- 各腳本完整選項見 `python3 scripts/sanity.py -h`、`python3 scripts/ci.py -h`、`python3 scripts/test.py -h`。

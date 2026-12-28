# RFC 0271 的進度：每天編好的 machopo 和下載頁

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-26

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 試跑的工具：`scripts/dist.py smoke` | ✅ | 2026-12-26 |
| 1b `nightly-release.yml`：三個平台編、試跑、量時間、記憶體和大小 | ✅ 接到 RFC 0273、0274 之後的 `main` 再跑過一次 | 2026-12-27 |
| 2a `--version`、圖示、Windows 的 console（manifest） | ✅ | 2026-12-27 |
| 2b 授權全文、`dist.py package`，試跑解開的下載檔 | ✅ 三個平台都在 runner 上打包、試跑過 | 2026-12-27 |
| 3a 發佈的 workflow 和要附的原始碼：`nightly-release.yml` 的 prepare、publish，`dist.py sources` | ✅ | 2026-12-28 |
| 3b 下載頁（`machopo.org` 的 repo） | ✅ | 2026-12-28 |
| 3c 建 `nightly-builds`，試著發佈一次，確認完刪掉 | ✅ | 2026-12-28 |
| 3d 接回 `main` | ✅ | 2026-12-28 |
| 3e 第一次真的發佈，下載頁上線，打開排程 | ✅ 排程還沒有自己跑過 | 2026-12-28 |
| 4a macOS 的簽章和 notarization | ✅ 每天的排程也簽。更新後 Keychain 還問不問密碼還沒有試 | 2026-12-28 |
| 4b Windows 的簽章 | 還沒開始，先問 Certum 准不准程式自動登入 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 試跑抓得到：JS 或 WebAssembly 算錯、畫出來的不對（包括拍到當掉的頁面）、wasm 腳本沒有作用、renderer 當掉、GPU process 重開、`machopo` 自己結束 | `python3 scripts/dist_test.py`（`ci.yml` 也跑） |
| 真的 `machopo` 過得了試跑 | `python3 scripts/dist.py smoke target/perf/machopo` |
| 打包：少了授權、版本或 commit 不對、C runtime 沒有附齊就停；包起來的解得開；說放不了 VP9 或 Opus 的試跑不過 | `python3 scripts/dist_test.py` |
| 執行檔裡的 crate 都有准許的授權和全文；存著的 V8 的授權是這一版的 | `python3 scripts/licenses_test.py` |
| 存著的圖示就是 `icon.py` 畫的；執行檔裡有圖示和 manifest；`--version` | `python3 scripts/icon_test.py`、`cargo test -p shell --test it executable::` |
| 附的原始碼：別的 commit、少了檔案就停 | `python3 scripts/dist_test.py`；真的：`python3 scripts/dist.py sources` |
| 簽章：Apple 沒有准就不換掉原來的檔案；鑰匙簽完就刪，哪一步失敗都不留下，log 裡沒有秘密 | `python3 scripts/dist_test.py`；真的：`nightly-builds` 的 workflow |
| 下載檔解開來跑得起來 | `python3 scripts/dist.py package`，再 `python3 scripts/dist.py smoke target/dist/<檔名>` |

## 做過的檢查

### 第 1 段

2026-12-26，macOS 26.7.3、M4。沒有改 Rust 的程式。

- **測試**：`dist_test.py` 12 個都過。
- **真的執行檔**：本機當天編的 `perf` build 過，約 0.5 秒。`details.md` 的「hardened runtime」那四種簽章也拿來試：正常的兩種過；什麼都不給的說 `Target crashed`；只給 `allow-jit` 的說 `a renderer crashed (killed, 9)`，就是只看截圖時漏掉的那一種。
- **mutation test**：`mutants-1.toml` 15 條，都抓到。其中兩條（不問有沒有當掉、等完才看）第一次是跑到時間上限才算抓到：測試給的等待時間是一小時。改成 3 秒，現在 4 秒就抓到。
- **workflow**：YAML 和 shell 的語法、macOS 的步驟（除了編）先在本機照跑過。
- **在 runner 上，2026-12-26**（`8d744243`，run 51944329839）：三個平台都編得過、試跑過。macOS 和 Windows 是第一次在 CI 上編 machopo。
- **在 runner 上，2026-12-27**（`d55b693b`，run 52114717514，rebase 到有 ANGLE 和系統解碼器的 `main`）：三個平台都編得過、試跑過。macOS 排了兩次都沒有等到機器，GitHub 自己取消的，第三次才開始。量到的在 `details.md` 的「大小」和「runner」。
- **rebase 時 git 沒有報、但會讓 workflow 失敗的兩處**：RFC 0273 和 0274 在共用的 `.github/actions/setup` 加了只有 Linux 才有的步驟（`/dev/udmabuf`），和 Ubuntu 22.04 沒有的套件（`libavcodec60`）。用讀的看到的，推之前就改了。
- **試跑工具在 Windows 上**，2026-12-27：本機編的 release（`c7d65ad2`）過，`dist_test.py` 也過。

### 第 2 段

2026-12-27。前面幾項在 Windows 11（26300）、RX 7900 XTX 上，最後的在 runner 上。

- **測試**：`dist_test.py` 26 個、`licenses_test.py` 10 個、`icon_test.py` 7 個都過；`shell` 加了 `executable.rs` 的 2 個和 `version_info` 的 2 個。
- **mutation test**：`mutants-2.toml`（腳本）29 條、`mutants-2-shell.toml`（Rust）7 條，都抓到。第一次漏了 3 條，都是 `icon.py` 寫檔案的地方：測試只看存著的圖檔，沒有看它現在會寫出什麼；改成兩邊都看。
- **真的下載檔**：`dist.py package`（日期和 commit 用 `2026-12-27`、`d55b693b`）從頭編 12 分鐘，包起來 57.9 MB，另外的 `.pdb` 是 102.6 MB。`dist.py smoke` 跑解開的，過；拿別的 commit 問它，照該失敗的失敗。
- **像使用者一樣打開**：解開後用 `ShellExecute` 開（和按兩下一樣），只多一個 machopo 的視窗，沒有 console；browser、GPU process、renderer 都在，視窗拿到了圖示，關掉之後沒有留下 process。
- **寫的時候改掉的**：`ubuntu-22.04` 的 Python 是 3.10，沒有 `tomllib`，兩個腳本改成不用它。連結器（`rust-lld`）不支援 `/PDBSTRIPPED`，所以 Windows 的函式名字沒辦法用小的 `.pdb` 附在下載檔裡，整份另外留。
- **`cargo test --workspace`**：10,706 個過、2 個失敗，都不是這份改的程式。這是 Windows 換成只有 VP9 和 Opus 的 FFmpeg（RFC 0274）之後第一次跑整套。
  - `media` 的 `player_video::a_file_may_have_pictures_that_are_broken`，每次都失敗，RFC 0275 修好了（`e123aedb`）：畫面整個是壞的 H.264，Linux 的解碼器說出錯，Windows 的 Media Foundation 不出聲、也不給畫面，player 就說可以播。測試期待的是 Linux 的。
  - `shell` 的 `hot_paths::a_large_message_to_another_sites_frame`，100 次有 1 次，修好了：頁面的時間粗化到 100 µs，mark 可能記得比實際早約 0.2 ms，而它前面 0.04 到 0.38 ms 才剛收到一則訊息，偶爾被算進來。現在 mark 之前先安靜 5 ms，量到的距離都在 9.6 ms 以上。RFC 0273 那次修的是另一個原因。
- **檢查**：`cargo clippy --workspace --all-targets`、`cargo fmt --check`、`sanity.py` 的八項都過。
- **在 runner 上**（`dbfcc21f`，run 52126969371）：三個平台都打包、解開、試跑過，這次 macOS 馬上就排到機器。macOS 讀得懂 `icon.py` 寫的 `.icns`（`iconutil`）。下載檔的大小和時間在 `details.md` 的「大小」和「runner」；試跑時系統有的解碼器：macOS 和 Windows 的 runner 有 H.264 和 AAC，`ubuntu-22.04` 都沒有。
- **沒有試的**：沒有裝開發工具的 Windows；別台 Mac 上下載回來的 dmg；Linux 桌面上的圖示。

### 第 3 段

2026-12-28。前面幾項在 Windows 11 上，試發佈在 runner 上。

- **測試**：`dist_test.py` 28 個都過。真的包了一次原始碼（6 秒），兩份都有該有的檔案。
- **mutation test**：`mutants-3.toml` 9 條，都抓到。第一次漏了一條：該有的檔案換成同名的資料夾也算數，補進了測試。
- **workflow 的 shell**：從 YAML 拿出來，用假的 `gh` 跑（每次呼叫都記下來）：
  - prepare：不發佈時不問 GitHub；第一次發佈；和上一個 Release 同一個 commit 就結束；那一天有別的 commit 的 Release 就失敗。讀 Release 的那幾行另外用真的 `gh` 對 `grempreg` 跑過。
  - publish：少一個或多一個檔案都停在建 draft 之前；先傳完、再 commit、最後才發佈；上次留下的 draft 會刪掉重來，已經發佈的不動；`SHA256SUMS` 對得上。
- **下載頁**：在本機用編好的網站看過三種情形。GitHub 有回答時有日期、commit、大小和 SHA-256；回答 403 時這些都不出現，連結照樣在；不准跑 JS 時三個連結都在。Windows、macOS、Linux 的 user agent 各自排在前面，手機、iPad 和 ChromeOS 不排。寬度 1280、375、320 都沒有超出去；導覽列多了一項，所以手機上「Web Platform Tests」縮成「WPT」。
- **push 到 `0271`**（`9cc62c25`，run 52134519027）：三個平台都打包、試跑過，publish 照設計跳過；CI（run 52134518920）也過。
- **從 `nightly-builds` 真的發佈**（那個 repo 的 run 52134553669）：
  - 第一次 macOS 等了 15 分鐘沒有排到機器。publish 沒有跑，沒有留下 Release、draft 或 commit。
  - 按「Re-run failed jobs」只重編 macOS，另外兩個平台和日期用第一次的，24 分鐘後自己發佈。
  - Release 的 7 個檔案都在，tag 指到 `latest.txt` 的那個 commit。照 `latest/download/` 的網址下載回來，`SHA256SUMS` 都對；Windows 的用 `dist.py smoke` 過；原始碼的資料夾名是 `9cc62c25`。
  - 再手動開始一次：認出是同一個 commit，不到一分鐘就成功結束，沒有重編。
  - 下載頁在本機讀 GitHub 真的 API（跨網域），日期、commit、大小和 SHA-256 都對。
  - 確認完把 Release 和 tag 刪掉，`latest.txt` 改回 `none yet`。
- **接回 `main` 前**（Windows 11，2026-12-28）：`main` 沒有新的 commit，不用 rebase。`cargo test --workspace` 10,707 個過、1 個失敗，就是第 2 段寫的 `player_video::a_file_may_have_pictures_that_are_broken`，`main` 上本來就這樣，修正跟著 RFC 0275 進來。`hot_paths` 的那個這次過了。clippy、fmt、`sanity.py` 的八項和 CI 跑的其他腳本都過。
- **第一次真的發佈**，2026-12-28（從 `nightly-builds` 手動開始，run 52162137602，`275ea3d9`）：39 分鐘，macOS 這次馬上就排到。名字是 `2026-12-27`，因為用的是 UTC 的日期。照 `latest/download/` 的網址下載回來，7 個檔案的 `SHA256SUMS` 都對；Windows 的用 `dist.py smoke` 過，再用它開了 Wikipedia 和 machopo.org（HTTPS）。
- **上線前更新 rustls**，2026-12-28：0.23.45 有 4 個公開的安全問題，會跟著下載檔出去，換成 0.23.47。沒有換到最新的：0.23.48 起改了交握預設的金鑰，和 Chrome 不一樣，也比較慢，要換得先決定送哪幾種。
- **下載頁上線**，2026-12-28：在 https://machopo.org/download/ 看過，寬的和 375 的都對，日期、commit、大小、SHA-256 都讀得到，每個連結都通。上線前補了一句：拿舊版來試時要另外給一個資料夾。
- **沒有試的**：排程（2026-12-28 打開，還沒有自己跑過）；`github-actions[bot]` 的 commit 算不算 60 天的活動（文件沒有說）；從瀏覽器下載之後 Gatekeeper 和 SmartScreen 的樣子（頁面照文件寫的）。

### 第 4 段

2026-12-28，在 Windows 11 上寫的，`dist_test.py` 裡 macOS 的工具都是假的。

- **測試**：`dist_test.py` 38 個都過。
- **mutation test**：`mutants-4.toml` 22 條，都抓到。第一次漏了一條：簽章時沒有把原本的 keychain 也留在清單裡，假的 `codesign` 沒有看清單；補上了。
- **workflow**：YAML 和 shell 的語法看過。
- **在 runner 上**（`bc024297`，run 52210351739，不簽也不發佈）：三個平台都打包、試跑過，`sign` 和 `publish` 照該跳過的跳過。macOS 的那一份抓回來讀它的簽章：有 hardened runtime，給的 entitlement 就是那兩個；JS、WebAssembly、wasm 腳本、GPU process 都正常。
- **鑰匙**（2026-12-28）：`nightly-builds` 的 environment `signing` 只准 `main` 用，五個秘密都在裡面。API key 用 `notarytool history` 試過，Apple 接受。
- **打開的順序**：這個 branch 先 merge 進 `main`（簽章預設是關的），`nightly-builds` 的 `nightly.yml` 才能傳 `sign` 和秘密，因為它呼叫的是 `main` 上的 workflow，那裡沒有的 input 會讓整個 workflow 開始不了。手動開始的預設不發佈。先只有它簽，過了一次才讓每天的也簽。
- **兩種執行分開排**：只試的和要發佈的原本在同一個 concurrency group，手動試一次會取消正在編的那天的 Release；現在各排各的。
- **第一次真的簽**（2026-12-28，`7d6611a2`，從 `nightly-builds` 手動開始，run 52222531544，不發佈）：排到機器之後一次就過。簽章加公證 58 秒，Gatekeeper 對 dmg 和裡面的 `.app` 都說 `Notarized Developer ID`，簽完的試跑也過。environment 的秘密傳得進被呼叫的 workflow，公開的 log 裡秘密都是 `***`，也沒有本名。簽好的檔案抓回來看：`.app` 和 dmg 都是 Developer ID Application（G2）簽的、有時間戳，dmg 上有 ticket，entitlement 就是那兩個。
- **簽章的機器很難排**：同一次執行裡，簽章的 job 連續三次各等 15 分鐘沒有 macOS 的 runner，被取消，第四次馬上排到。GitHub 的說明是 arm64 的 macOS 機器不夠。同一天編譯的兩次都等了 5 分鐘排到。所以改成在編它的那一台簽（已決定的事項第 11 條）。
- **第一個簽過的 Release**（2026-12-28，`321a2a2f`，從 `nightly-builds` 手動開始，run 52234905796）：在編它的那一台簽，第一次就過，從開始到發佈 46 分鐘。macOS 等了 10 分鐘排到機器、編了 33 分鐘、簽章加公證 62 秒，簽完的試跑也過。Windows 和 Linux 的 job 不在 `signing` 裡，照樣跑。從下載頁的連結抓回來對過：七個檔案和 `SHA256SUMS` 一致，`.app` 和 dmg 都是 Developer ID Application 簽的，dmg 上有 ticket；下載頁自己換成了這一版的日期、commit 和 SHA-256。
- **在真的 Mac 上**（2026-12-28，人試的）：從下載頁用瀏覽器下載那一個 Release，拖進「應用程式」再打開，只問一次要不要開就開了，不用到「系統設定」放行。下載頁的 macOS 說明跟著改了，拿掉「Open Anyway」的兩步。
- **沒有試的**：更新後 Keychain 還問不問密碼（要等下一個 Release）；GPU 解碼在 hardened runtime 底下。

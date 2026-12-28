# RFC 0271 的進度：每天編好的 machopo 和下載頁

<!-- 設計理由寫在 README.md，支撐決定的查證和量測寫在 details.md，目前仍然成立的限制寫在 docs/limitations.md。 -->

開始日期：2026-12-26
完成日期：2026-12-28（在 GitHub 的 `macos-15`、`windows-2025`、`ubuntu-22.04` 上編和試跑；Windows 11（26300），RX 7900 XTX；macOS 26.7.3，M4。下載回來的 macOS 版在真的 Mac 上打開過）

第 1 段之後停下來等 RFC 0274，2026-12-27 接著做。Windows 的簽章原本排在第 4 段，沒有做（`README.md` 的「已決定的事項」第 10 條）。

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1a 試跑的工具：`scripts/dist.py smoke` | ✅ | 2026-12-26 |
| 1b `nightly-release.yml`：三個平台編、試跑，量時間、記憶體和大小 | ✅ | 2026-12-27 |
| 2a `--version`、圖示、Windows 的 console（manifest） | ✅ | 2026-12-27 |
| 2b 授權全文、`dist.py package`，試跑解開的下載檔 | ✅ | 2026-12-27 |
| 3a 發佈的 workflow 和要附的原始碼：`nightly-release.yml` 的 prepare、publish，`dist.py sources` | ✅ | 2026-12-28 |
| 3b 下載頁（`machopo.org` 的 repo） | ✅ | 2026-12-28 |
| 3c 建 `nightly-builds`，試著發佈一次，確認完刪掉 | ✅ | 2026-12-28 |
| 3d 第一次真的發佈，下載頁上線，打開排程 | ✅ | 2026-12-28 |
| 4 macOS 的簽章和公證 | ✅ | 2026-12-28 |

## 驗收

| 領域 | 項目 | 怎麼驗證 |
| --- | --- | --- |
| 試跑 | 抓得到：JS 或 WebAssembly 算錯、畫出來的不對（包括拍到當掉的頁面）、wasm 腳本沒有作用、放不了 VP9 或 Opus、renderer 當掉、GPU process 重開、`machopo` 沒有正常結束 | `python3 scripts/dist_test.py`（`ci.yml` 也跑） |
| | 真的下載檔解開來跑得起來 | `python3 scripts/dist.py package`，再 `python3 scripts/dist.py smoke target/dist/<檔名>` |
| 打包 | 少了授權、版本或 commit 不對、C runtime 沒有附齊就停；包起來的解得開 | `python3 scripts/dist_test.py` |
| | 圖示就是 `icon.py` 畫的；執行檔裡有圖示和 manifest；`--version` | `python3 scripts/icon_test.py`、`cargo test -p shell --test it executable::` |
| 授權 | 執行檔裡的 crate 都有准許的授權和全文；存著的 V8 的授權是這一版的 | `python3 scripts/licenses_test.py` |
| | 附的原始碼是同一個 commit 的，少了檔案就停 | `python3 scripts/dist_test.py`；真的：`python3 scripts/dist.py sources` |
| 簽章 | Apple 沒有准就不換掉原來的檔案；鑰匙簽完就刪，哪一步失敗都不留下，log 裡沒有秘密 | `python3 scripts/dist_test.py` |
| | 真的簽得成，Gatekeeper 認得；從瀏覽器下載之後打開，只問一次 | `nightly-builds` 的 workflow；手動，在 Mac 上（`docs/test-gaps.md` 的「只做過手動確認」） |
| 發佈 | 三個平台都成功才發佈，`latest` 整份一次換過去，同一個 commit 不重發，已經有的不覆蓋 | `nightly-builds` 的 workflow（下面的「在 runner 上」） |
| 下載頁 | 連結、日期、commit、大小和 SHA-256 是最新的 Release 的；讀不到 API、沒有 JS 時連結照樣能用 | 手動，在瀏覽器裡看 |

## 做過的檢查

**測試**（最後的程式，2026-12-28）

| 跑了什麼 | 結果 |
| --- | --- |
| `dist_test.py`、`licenses_test.py`、`icon_test.py`，Windows 11 | 38、10、7 個都過 |
| `cargo test --workspace`，加上 fmt 和 clippy，Linux 的 CI（`321a2a2f`，run 52234879421；之後只改了文件） | 都過 |
| `cargo test --workspace`，Windows 11，第 3 段接回 `main` 前 | 10,707 個過、1 個失敗：`player_video::a_file_may_have_pictures_that_are_broken`，下面的「找到的問題」。之後這份只換了 rustls 的版本，沒有再改 Rust 的程式 |
| `sanity.py` 的八項 | 都過 |

**mutation test**：82 條，都抓到。

| 哪裡 | 條數 | 第一次漏掉的 |
| --- | ---: | --- |
| 試跑（`dist.py smoke`） | 15 | 沒有漏。兩條是跑到時間上限才算抓到，把測試裡等的時間從一小時改成 3 秒 |
| 打包、授權、圖示的腳本 | 29 | 3 條，都是 `icon.py` 寫檔案的地方：測試只看存著的圖檔，沒有看它現在會寫出什麼。改成兩邊都看 |
| `--version`、執行檔裡的圖示和 manifest（Rust） | 7 | 沒有 |
| 附的原始碼 | 9 | 1 條：該有的檔案換成同名的資料夾也算數 |
| 簽章 | 22 | 1 條：簽的時候沒有把原本的 keychain 留在清單裡，假的 `codesign` 沒有看清單 |

**在 runner 上**。時間、記憶體和大小在 `details.md` 的「大小」和「runner」。

| 日期 | commit 和 run | 做了什麼 | 結果 |
| --- | --- | --- | --- |
| 2026-12-26 | `8d744243`，51944329839 | 編、試跑 | 三個平台都過。macOS 和 Windows 是第一次在 CI 上編 machopo |
| 2026-12-27 | `d55b693b`，52114717514 | 同上，有了 ANGLE 和系統的解碼器 | 都過。macOS 兩次沒有等到機器，第三次才開始 |
| 2026-12-27 | `dbfcc21f`，52126969371 | 打包，試跑解開的 | 都過。`iconutil` 讀得懂 `icon.py` 寫的 `.icns` |
| 2026-12-28 | `9cc62c25`，`nightly-builds` 的 52134553669 | 試著發佈 | macOS 第一次沒有等到機器：沒有留下 Release、draft 或 commit。按「Re-run failed jobs」只重編 macOS，24 分鐘後自己發佈。再開始一次，認出是同一個 commit，不到一分鐘結束。確認完刪掉了 |
| 2026-12-28 | `275ea3d9`，52162137602 | 第一次真的發佈（`2026-12-27`） | 39 分鐘 |
| 2026-12-28 | `bc024297`，52210351739 | 打包，有 hardened runtime，不簽 | 都過。讀 macOS 的簽章：給的 entitlement 就是那兩個 |
| 2026-12-28 | `7d6611a2`，52222531544 | 第一次真的簽，在另一台 runner 上，不發佈 | 簽章和公證 58 秒，一次就過；但是排了四次才有機器，所以改成在編它的那一台簽 |
| 2026-12-28 | `321a2a2f`，52234905796 | 第一個簽過的 Release（`2026-12-28`） | 46 分鐘：macOS 等機器 10 分、編 33 分、簽章和公證 62 秒 |

**發佈出去的東西**

- 照 `latest/download/` 的網址抓回來，7 個檔案都在，`SHA256SUMS` 都對，tag 指到 `latest.txt` 的那個 commit。Windows 的用 `dist.py smoke` 過，也開了 Wikipedia 和 machopo.org（HTTPS）。
- macOS 的（`2026-12-28`）：`.app` 和 dmg 都是 Developer ID Application（G2）簽的，有時間戳，dmg 上有 ticket；Gatekeeper 對兩個都說 `Notarized Developer ID`，簽好的試跑也過。公開的 log 裡秘密都是 `***`，沒有本名。
- **在真的 Mac 上**（2026-12-28，人試的）：用瀏覽器從下載頁下載，拖進「應用程式」再打開，只問一次要不要開，不用到「系統設定」放行。
- **在 Windows 上像使用者一樣打開**（2026-12-27）：解開後用 `ShellExecute` 開（和按兩下一樣），只多一個 machopo 的視窗，沒有 console；browser、GPU process、renderer 都在，關掉之後沒有留下 process。

**發佈的 workflow 的 shell**：從 YAML 拿出來，用假的 `gh` 跑，每次呼叫都記下來。

- prepare：不發佈時不問 GitHub；和上一個 Release 同一個 commit 就結束；那一天有別的 commit 的 Release 就失敗。
- publish：少一個或多一個檔案都停在建 draft 之前；先傳完、再 commit、最後才發佈；上次留下的 draft 刪掉重來，已經發佈的不動。

**下載頁**：GitHub 有回答、回答 403、不准跑 JS 三種情形都看過；Windows、macOS、Linux 的 user agent 各自排在前面，手機、iPad 和 ChromeOS 不排；寬度 1280、375、320 都沒有超出去。上線之後和簽章之後各再看過一次。

## 找到的問題

- **共用的 `.github/actions/setup` 多了 Ubuntu 22.04 沒有的東西**（`libavcodec60`，和只有 Linux 才有的 `/dev/udmabuf`）：RFC 0273 和 0274 加的，rebase 時 git 不會報。用讀的看到，推之前就改了。
- **`ubuntu-22.04` 的 Python 是 3.10**，沒有 `tomllib`，兩個腳本改成不用它。
- **`rust-lld` 不支援 `/PDBSTRIPPED`**，所以 Windows 的函式名字沒辦法用小的 `.pdb` 附在下載檔裡，整份另外留。
- **手動試一次會取消正在編的那天的 Release**：只試的和要發佈的在同一個 concurrency group。分開了。
- **rustls 0.23.45 有 4 個公開的安全問題**，上線前換成 0.23.47。沒有換到最新的：0.23.48 起改了交握預設的金鑰，和 Chrome 不一樣，也比較慢，要換得先決定送哪幾種。
- 跑整套測試時碰到、不是這份造成的兩個：
  - `media` 的 `player_video::a_file_may_have_pictures_that_are_broken`，在 Windows 上每次都失敗：畫面整個是壞的 H.264，Linux 的解碼器說出錯，Media Foundation 不出聲、也不給畫面，player 就說可以播。RFC 0275 修好了（`e123aedb`）。
  - `shell` 的 `hot_paths::a_large_message_to_another_sites_frame`，100 次有 1 次：頁面的時間粗化到 100 µs，mark 可能記得比實際早約 0.2 ms，剛收到的訊息偶爾被算進來。現在 mark 之前先安靜 5 ms。
- `browser` 的 `referrer::long_hash_and_long_url_subresources_sanitize_referrer_without_killing_renderer` 在 CI 上逾時過一次（2026-12-28，`577bbe1a`），那個 commit 沒有改 Rust 的程式。之後的兩次都過，原因還沒有查。

## 沒有試的

- 排程自己開始的那一次：2026-12-28 打開，到這裡為止都是手動開始的。
- 更新之後 Keychain 還問不問密碼：要等下一個 Release。
- 在 hardened runtime 底下用顯示卡解影片。
- Windows 上用瀏覽器下載之後 SmartScreen 的樣子（下載頁照文件寫的）、沒有裝開發工具的 Windows；Linux 桌面上的圖示。
- `github-actions[bot]` 的 commit 算不算 60 天的活動，文件沒有說。

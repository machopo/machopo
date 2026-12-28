# RFC 0271 的細節：每天編好的 machopo 和下載頁

這份是 `README.md` 的補充，放支撐它的細節。`README.md` 裡的結論和決定以那邊為準，這裡不重複。沒有讀到直接證據、也沒有試過的標【推論】。網頁上的資料都是 2026-12-26 讀的。

## 現況

2026-12-26，`946beb0c`：

- CI（`ci.yml`、`nightly.yml`）都只在 `ubuntu-24.04` 上。`grempreg` 和 rusty_v8 的 fork 的 CI 已經在三個平台上編東西，但編的不是 machopo。
- 主 repo 的 Actions cache 用了 10.5 GB，上限是 10 GB，滿了會先丟最久沒用的。
- `nightly.yml` 的 cron 是 02:37 UTC，2026-12-16 到 12-26 的 11 次實際在 08:31 到 13:43 開始；4 次失敗（12-18、12-19、12-22、12-26）。
- `machopo.org` 是 Astro 的靜態網站，用 GitHub Pages。它自己的 Releases 有一個滾動的 `latest`，放 WPT 的明細，每天由量測的那台機器更新。
- `machopo` 沒有 `--version`、圖示、`Info.plist`，也沒有設 `windows_subsystem`。`Browser.getVersion` 的 `revision` 是空字串。

## 大小

2026-12-26，macOS arm64，本機當天編的 `perf` build 的 `machopo`：

| | 大小 | gzip -9 | xz -6 |
| --- | --- | --- | --- |
| 原樣 | 171.1 MB | | |
| 去掉除錯資訊（`strip -S`） | 159.9 MB | 54.9 MB | |
| 符號也去掉（`strip`） | 126.3 MB | 51.0 MB | 34.0 MB |

machopo 的原始碼（`git archive`，gzip）是 24.3 MB，每個 Release 都要附。2026-12-28 是 25.8 MB，`grempreg` 的（FFmpeg 整份）是 18.2 MB；一個 Release 全部約 330 MB。

2026-12-27，runner 編的 `perf` build（有 ANGLE，沒有 H.264 和 AAC）：

| | 原樣 | 去掉除錯資訊 | 再 gzip -9 |
| --- | --- | --- | --- |
| macOS | 169.6 MB | 158.4 MB | 54.3 MB |
| Windows | 152.4 MB（除錯資訊本來就在 `.pdb`） | 152.4 MB | 57.6 MB |
| Linux | 655.1 MB | 197.4 MB | 65.7 MB |

打包好的下載檔（2026-12-27，runner，連同授權全文）：macOS 的 `.dmg` 61.7 MB，Windows 的 `.zip` 57.9 MB（另外的 `.pdb` 102.5 MB），Linux 的 `.tar.gz` 66.0 MB。

GitHub 的限制是每個檔案 2 GiB、每個 Release 1000 個檔案，總大小和流量沒有上限，所以舊的不用清。

## hardened runtime

Notarization 要求 hardened runtime（Apple 的「Notarizing macOS software before distribution」），它預設不准產生可執行的記憶體，V8 和 wasmtime 都要。2026-12-26 在 macOS 26.7.3、M4 上，把同一個 `perf` build 用 ad-hoc 簽章（`codesign -s - -o runtime`）配不同的 entitlement，headless、預設的 sandbox，各開一頁 JS 和一頁 wasm 腳本（`tests/scenarios/pages/wasm-hello.html`）：

| entitlement | JS（V8） | wasm 腳本（wasmtime） |
| --- | --- | --- |
| 沒有開 hardened runtime | 正常 | 正常 |
| 開了，什麼都不給 | 當掉：V8 配置不到放程式碼的記憶體 | 當掉：`CODESIGNING`、`Invalid Page` |
| `allow-jit` | 正常 | 當掉：同上 |
| `allow-jit` 和 `allow-unsigned-executable-memory` | 正常 | 正常 |

- wasmtime 沒有用 `MAP_JIT` 配置程式碼的記憶體：一般的 `mmap` 拿可讀寫的，寫完用 `mprotect` 改成可執行（50.0.1 的 `sys/unix/mmap.rs` 和 `code_memory.rs`）。所以第二個 entitlement 也要給（已決定的事項第 12 條），除非讓我們的 wasmtime 的 fork 改用 `MAP_JIT`。
- renderer 和 GPU process 是同一個執行檔再開一次，所以 entitlement 是共用的。Chromium 是分成好幾個 helper app，各給各的：renderer 和 GPU 的只有 `allow-jit`，主程式沒有這一類的（2026-12-28 看的 `chrome/app/*.plist`）。
- 沒有簽章的下載檔原本沒有 hardened runtime，什麼都不擋；所以兩個都給也比原本的嚴。
- **試跑時踩到的**：第一次的腳本對 wasm 腳本那一頁只看有沒有截到圖，四種都「成功」。看 log 才發現 renderer 被 signal 9 結束，截到的是「This page crashed」。
- 沒有試：真的 Developer ID、notarization、硬體解碼、`.app` 裡面。

## Windows 的 console

2026-12-27 在 Windows 11（26300）上，用一個會印字、再開一個子 process 的小程式試。「檔案總管」是 `ShellExecute`，「PowerShell」讀的是 console 的畫面：

| | 檔案總管 | PowerShell |
| --- | --- | --- |
| console 程式（現在） | 有 console | 都印得出來，等它結束 |
| 視窗程式 | 沒有 | 什麼都沒有，不等它結束 |
| 視窗程式，啟動時 `AttachConsole` | 沒有 | 自己印的有，子 process 的沒有；不等它結束，之後印的接在提示字元後面 |
| console 程式，啟動時 `FreeConsole` 再 `AttachConsole`（Servo） | 先有再關掉；子 process 開不起來 | 都印得出來，等它結束 |
| console 程式，manifest 是 `detached` | 沒有 | 都印得出來，等它結束 |

- 輸出導到 pipe 時，五種都一樣，都收得到。
- 把 manifest 加進 `machopo.exe`（`c7d65ad2` 的 release）的複本，用 `ShellExecute` 開：原本的多一個 Windows Terminal 的視窗，加了的沒有；網頁照常，browser、GPU process、renderer 都在，`dist.py smoke` 也過。
- `FreeConsole` 之後開不了子 process，多半是 Rust 的標準函式庫還拿著關掉的 console 的 handle【推論：ludusavi 的 `main.rs` 記了一樣的問題和繞過的寫法，指到 rust-lang/rust#113277】。
- Chrome、Edge、Firefox、VS Code 的執行檔都是視窗程式。Chrome 的正式版要 `--enable-logging` 或 `--headless` 才接回終端機（`content_main.cc`）；Firefox 的 launcher 和子 process 都會接（`UseParentConsole`）。用 `consoleAllocationPolicy` 的有 syncthing、darktable、ludusavi。
- 進到執行檔的方式：`shell` 的 `build.rs` 自己寫出 `.res`（圖示和 manifest），交給連結器。格式只是一個個帶標頭的項目，不用 Windows SDK 的 `rc.exe`，也不用多一個 crate。圖示放進執行檔之後，檔案總管就看得到；視窗和工作列的要另外設，winit 註冊的視窗類別沒有圖示。
- Windows 11 24H2（26100）以上才有這個設定，更舊的忽略它。2026-12-27 微軟還支援的家用版和專業版是 25H2 和 26H2。

## 沒有簽章時會怎樣

- **macOS**：Apple Silicon 的執行檔一定要有簽章，連結器會自動加 ad-hoc 的。macOS 15 起，按住 Control 點「打開」不能再略過 Gatekeeper，要到「系統設定 → 隱私權與安全性」放行。`.app` 整包也要重新 ad-hoc 簽過，不然可能說「已損毀」、連放行的按鈕都沒有【推論】。
- **Keychain**：`os_crypt` 的主金鑰在 Keychain 裡，系統照程式的簽章決定誰能讀。ad-hoc 的沒有開發者的身分，只認得那一個檔案，所以每次更新後多半會再問一次【推論】。第 2 段用兩個不同的 build、自己的 `--user-data-dir` 和另外的登入帳號確認，不要用平常的 profile。
- **Windows**：SmartScreen 會警告沒有簽章的程式，要選「其他資訊」再選「仍要執行」。沒有簽章時信譽跟著每一個檔案算，每天的新檔案都從零開始。
- **Windows 的 Smart App Control**（Windows 11，開著的時候）：微軟的服務不認得、又沒有簽章的程式直接擋下來，不能只放行一個，只能把整個功能關掉。它看每一個執行檔，不只是下載回來的。簽章有效就准它跑。
- **renderer 的 sandbox**：renderer 只載入 Microsoft 簽章的 DLL（`docs/limitations.md`），一起附的 C runtime 是 Microsoft 簽的，應該沒事【推論】，第 2 段要試。

## macOS 的簽章和 notarization

2026-12-28 查的，都是 Apple 的文件：

- **誰能辦**：個人用本名註冊，每年 99 美元；減免只給非營利組織、學校和政府機關。`Developer ID Application` 的憑證只有帳號的主人（Account Holder）能建，最多五張。
- **順序**：用 Developer ID 簽 `.app`，要有 hardened runtime 和安全的時間戳，不能有 `get-task-allow`；包成 dmg；整個 dmg 送給 notary service，它也會看裡面的 `.app`；過了之後把 ticket 釘上去（`stapler`），沒有網路時 Gatekeeper 也看得到。ticket 可以釘在 `.app` 或 dmg 上，不能釘在 zip 上。
- **要多久**：Apple 說大部分 5 分鐘內，98% 在 15 分鐘內，偶爾更久；一天不要超過 75 次。
- **CI 要拿到的東西**：憑證和它的私鑰（`.p12`）、那份檔案的密碼，和送 notarization 用的 App Store Connect API key。
- **ticket 釘在哪裡**：只釘在 dmg 上，送一次。`.app` 裡沒有，拖出來之後第一次打開時 Gatekeeper 上網問【推論】；沒有網路又第一次打開的瀏覽器很少。Chromium 送兩次，`.app` 和 dmg 都釘。
- **不續約時**：已經簽過的照樣能下載、安裝、執行；憑證過期之後不能再簽新的。現在這張（G2 Sub-CA、RSA 2048）2028-01-27 到期，只有 13 個月，不是好幾年，所以要記得換；怎麼換在 `docs/testing.md` 的「CI」。
- **憑證被撤銷時，用它簽過的全部都打不開**，裝好的也是。所以鑰匙外洩時，撤銷它也會讓之前的每一版 nightly 失效。

在哪裡簽：

| | 鑰匙碰得到什麼 | macOS 的 runner | 工具 |
| --- | --- | --- | --- |
| 編它的 job 的最後幾步（選的） | 同一台機器剛跑過幾百個依賴的 build script，其中一個有問題就能留下程式等著偷 | 一台 | Apple 的 `codesign`、`notarytool` |
| 另一台 macOS 的 runner | 只有我們的簽章腳本，不編譯、不執行別人的程式 | 兩台，等不到的機會變多（2026-12-28 試的那次，四次有三次等不到）；重跑時只重簽，不用重編 | 同上 |
| Intel 的 macOS 的 runner（`macos-15-intel`） | 同上 | 一台 arm64 的、一台 Intel 的；沒有在我們的 repo 試過好不好等。支援到 2027 年 8 月，之後有 `macos-26-intel` | 同上；簽完不能試跑，machopo 是 arm64 的 |
| Linux 的 runner | 同上 | 一台 | `rcodesign`（第三方；Mozilla 的簽章服務用它送 notarization）。Linux 上沒有 `hdiutil`：dmg 要用另外的工具做，或改成 zip，網址和下載頁跟著改 |

## Windows 的簽章

2026-12-28 查的。個人、每天自動簽一個檔案（`machopo.exe`；C runtime 是 Microsoft 簽的）：

| | 每天自動簽 | 一年 | 結論 |
| --- | --- | --- | --- |
| **Certum 的開源憑證，雲端**（選的） | 可以：登入要 TOTP，程式算得出來；每月 5000 次 | 49 歐元 | 只發給個人，名字是「Open Source Developer」加本名；要驗證身分，專案的公開資料要看得出申請人和它的關係 |
| SSL.com 的個人憑證和 eSigner | 可以，官方的工具支援 | 約 430 美元：憑證 129、eSigner 180（240 次），超過的每次 1 | 備案 |
| Artifact Signing（微軟，以前叫 Trusted Signing） | 可以，官方的 action | 約 120 美元 | 個人只限美國和加拿大；公司的多幾個地區，微軟的兩頁文件寫的不一樣 |
| SignPath Foundation | 不行：每次發佈都要人核准 | 免費 | 憑證是基金會的名字；也要專案有一定的名氣 |
| Microsoft Store | 沒有查 | 沒有查 | Store 的規定：瀏覽器要用 Chromium 或 Gecko 的引擎 |

- **EV 憑證沒有用**：微軟說 2024 年起它不再讓 SmartScreen 直接放行，和一般的一樣要累積。
- **簽了之後**：信譽跟著簽章的身分走，不用每天從零開始；要多少下載量，微軟沒有說，只說可能要幾個星期、幾百次安裝。
- **Certum 沒有查到的**：它的條款准不准程式自動登入。自動的工具都不是官方的：`SimplySignDesktop.exe /autologin` 沒有寫在文件裡；[`ssign`](https://github.com/Le-Syl21/ssign) 是 2026-07 才有的 Rust 程式，在 Linux 上直接對 Certum 的服務簽，主要是一個人在維護。
- **TOTP 的種子等於私鑰**：拿到它和帳號的電子郵件，就能一直用這個名字簽東西，到重發為止。和 macOS 的一樣，要放在編譯碰不到的 job。
- **憑證最長 459 天**（2026-02-27 起，所有發行者都一樣），每年要換一次。

## 檔案放哪裡

| | 舊版 | 換成新版 | 額外的權限 | 固定的網址 | 其他 |
| --- | --- | --- | --- | --- | --- |
| **獨立的 repo，每天一個 Release**（選的） | 都在 | 整份一次 | 要能寫另一個 repo | `releases/latest/download/` | 主 repo 不受影響 |
| 主 repo 的滾動 `nightly` tag | 沒有 | 一個一個檔案覆蓋 | 不用 | `releases/download/nightly/` | tag 每天移動，不能開 immutable releases |
| 主 repo 每天一個 prerelease | 都在 | 整份一次 | 不用 | 沒有：`latest` 不算 prerelease，頁面一定要讀 API | 主 repo 每天多一個 tag，訂閱 Release 的人每天收到通知；之後的正式版被淹沒 |
| S3 或 R2 | 自己管 | 自己做 | 雲端的帳號和鑰匙 | 自己的網域 | 要付費；Servo 用這個，也同時發 Release |

`latest` 是「最新的、不是 draft 也不是 prerelease 的」，照 `created_at` 排。`created_at` 不是發佈的時間：`grempreg` 的 `machopo-v9.1-4` 是 05:26:01，發佈是 05:34:46。Servo 發佈時也明確指定 `make_latest`。

頁面不能直接讀 Release 裡的檔案（例如一份 `nightly.json`）：下載的網址沒有允許跨網域的 header（試過 `grempreg` 的 `SHA256SUMS`）。API 有（`Access-Control-Allow-Origin: *`），而且每個檔案有 `digest`（`sha256:…`）和 `size`，所以日期、commit、雜湊都從 API 拿，commit 寫在 Release 的名稱裡。

## 怎麼寫另一個 repo

workflow 的 `GITHUB_TOKEN` 只能寫自己的 repo。

| | 優點 | 缺點 |
| --- | --- | --- |
| **`nightly-builds` 只放排程，呼叫主 repo 的 workflow**（選的，2026-12-28） | 不用任何鑰匙；workflow 和打包的程式都在主 repo、同一個 commit；cache 也有自己的 10 GB | 執行紀錄在另一個 repo；公開的 repo 60 天沒有活動，排程會被停掉（發 Release 算不算活動，沒有查到） |
| GitHub App（2026-12-26 的看法） | GitHub 對長期使用的建議；每次換到的 token 一小時就過期；不綁在某個人身上 | 要建一個 App，保管它的私鑰 |
| fine-grained PAT | 設定最快 | 綁在建的人身上；有期限的話到期那天會停（最長 366 天，也可以不設） |
| 整個 workflow 放在 `nightly-builds` | 不用任何鑰匙 | 打包的改動和程式不在同一個 commit；60 天的問題同上 |

選的那一種靠 GitHub 文件寫明的三件事（2026-12-28 查的，當天試發佈過，都對）：

- 公開的 repo 的 workflow，別的 repo 可以用 `workflow_call` 呼叫。
- 被呼叫的拿到呼叫那一方的 `github.token`，權限只能往下減、不能加。所以那邊給 `contents: write`，主 repo 的 workflow 裡除了 publish 都減成唯讀。
- `github` 的內容都是呼叫那一方的（`github.sha` 是 `nightly-builds` 的），`job.workflow_sha` 才是 workflow 自己的 commit。checkout 用它，不能用預設的。

不管哪一種：build 的 job 沒有寫入的權限，publish 不執行 repo 裡的程式，用到的 action 釘在 commit（`grempreg` 的做法）。

## runner

公開的 repo 免費，不限時數：

| | CPU | 記憶體 |
| --- | --- | --- |
| `macos-15`、`macos-26`（arm64） | 3（M1） | 7 GB |
| `windows-2025` | 4 | 16 GB |
| `ubuntu-22.04`、`ubuntu-24.04` | 4 | 16 GB |

一個 job 最多 6 小時。不用 cache 從頭編 `perf`（ThinLTO），第 1 段量到的：

| | 編譯 | 最大的 process 用的記憶體 | 執行檔要系統有的 |
| --- | --- | --- | --- |
| `macos-15` | 28 分 | 3.9 GB，沒有用到 swap | 系統的 framework |
| `windows-2025` | 29 分 | 量不到（page file 最多用了 1.0 GB） | `VCRUNTIME140.dll`、`VCRUNTIME140_1.dll` 要附，其他的 Windows 都有 |
| `ubuntu-22.04` | 20 分 | 5.8 GB | glibc 2.35、`libasound.so.2`、`libfontconfig.so.1`、`libgcc_s.so.1` |

第 2 段再編一次（連同打包）：macOS 33 分、Windows 36 分、Linux 15 分。第 3 段又編了兩次，整個 job 是 macOS 24、28 分，Windows 22、25 分，Linux 14、22 分；第一次真的發佈是 28、38、22 分。每次差好幾分鐘，Windows 的差最多。

- **macOS 的 7 GB 夠**，不用少幾條 thread、調高 `codegen-units` 或拿掉 LTO。
- **為什麼是 `ubuntu-22.04`**：在哪一版編，要的 glibc 就差不多是那一版的。Debian 12（2.36）【推論】和 Ubuntu 22.04 打得開；在 24.04 上編最高可能要到 2.39【推論】，這兩個就打不開了。`libavcodec` 是執行時才找的，和在哪裡編無關；這兩個發行版自己的都比 60 舊（22.04 的是 58），打得開但播不了 H.264 和 AAC。
- **`ubuntu-22.04` 之後會被拿掉**：GitHub 最多留兩個正式的版本（`runner-images` 的 README，2026-12-27），而 26.04 已經有了；還沒有查到公告的日期。到時候在新的 runner 上用 Ubuntu 22.04 的容器編。
- **macOS 的 runner 會等不到**：2026-12-27 連續兩次排了 15 分鐘沒有空的機器，GitHub 把那個 job 取消了，另外兩個平台照樣做完；第三次才排到。2026-12-28 試發佈時又遇到一次，前後 8 次有 3 次。這是 GitHub 的機器不夠（[runner-images#15291](https://github.com/actions/runner-images/issues/15291)，2026-11-10 開的，GitHub 的人回答是容量的問題，重跑不一定有用；`macos-15` 和 `macos-26` 都會）。那裡有人統計自己三個公開 repo 的 macOS job：11 月有 2% 等不到，12 月到 22 日是 13%。

接回 `main` 之前，`workflow_dispatch` 按不到（要那個檔案已經在 `main` 上），所以在 branch 上是靠 `push` 觸發的，接回時拿掉了。之後在 branch 上改這個 workflow，直接手動開始、選那個 branch。

## Servo 的做法

`release-github.yml`，每天 22:15 UTC：

1. 用日期當 tag，在 `servo/servo-nightly-builds` 建 draft。
2. 叫各平台平常用的 workflow，用 `production` profile 編。
3. 每個平台把檔案和 `.sha256` 傳到 Release 和 S3；S3 上有一份帶時間的，一份固定路徑的。
4. 用 `attest-build-provenance` 證明檔案的來源。
5. 都成功才發佈成 latest；有失敗的改成 prerelease。

另外：macOS 的 dmg 做好之後跑一次簡單的測試；沒有找到簽章的步驟，下載頁寫「not currently signed」和放行的方法；沒有清掉舊版的步驟；下載頁的連結寫死在一個 JSON 裡，不顯示日期。

## 授權

依賴的授權（`cargo metadata`，連同只有建置和測試用的）：絕大多數是 MIT、Apache-2.0、BSD、ISC、Zlib、Unicode 之類的。要多做事的：

- **MPL 2.0，16 個**：`cssparser`、`cssparser-macros`、`selectors`、`dtoa-short`、`webdriver`、`audio_thread_priority` 和 Symphonia 的 10 個。要告訴人原始碼在哪裡。
- **可以選的**：`ittapi`、`ittapi-sys`（GPL-2.0 或 BSD-3-Clause）選 BSD；`r-efi` 選 MIT 或 Apache。
- **不在 `cargo metadata` 裡的**：V8 和它帶的函式庫、FFmpeg、ANGLE。mimalloc、aws-lc、ring、zstd 的 C 放在各自的 crate 裡，它們的授權檔在比較深的資料夾，一起收；SQLite 是公有領域，沒有要附的。

**用自己的 `scripts/licenses.py` 收**，不用 `cargo-about`（2026-12-27）。`cargo-about` 也只看 crate：V8、FFmpeg、ANGLE、標準函式庫都要另外處理，還要在三個 runner 上各裝一個工具。自己的約 300 行、只用標準函式庫，從 `cargo metadata` 找出真的連進執行檔的 crate，讀每一個自己帶的檔案。要補的有兩種，放在 `resources/licenses/`：

- **沒有附全文的 crate**：Windows 上 27 個、Linux 26 個、macOS 52 個（多半是 `objc2` 的），`Cargo.toml` 只寫了是哪一種。用 SPDX 的標準全文，填上作者。
- **V8**：prebuilt 的函式庫沒有帶任何授權。照函式庫裡有的東西，從 fork 的 submodule 在那個 commit 的檔案讀，一共 30 份；換 V8 的版本之後沒有重讀，打包會失敗。

`zstd` 可以選 BSD 或 GPL 2，選 BSD，不附它的 GPL 全文。

**LGPL 2.1 第 6 條**：靜態連結時，6(a) 要附上函式庫的完整原始碼，和用它的程式（原始碼或 object 都可以），讓人改了函式庫能重新連結；6(d) 說如果是讓人從某個地方下載，就在同一個地方提供這些。還要有明顯的說明和授權全文。FFmpeg 自己的建議是動態連結，那是 6(b)，比較省事但不是唯一的；我們不選，因為 Windows 的 renderer 只載入 Microsoft 簽章的 DLL。

## H.264 和 AAC

2026-12-26 的比較，那時 machopo 還自己帶這兩種的解碼器。之後 RFC 0274 讓三個平台都改用系統的，下面的「現在」是那之前的樣子，選的「都不帶」也變成「不帶解碼器，用系統的」（已決定的事項第 2 條）。

不是法律意見。Via LA 網頁上的（原本 MPEG LA 的專利池）：

| | 每一份的費用 | 免費的額度 |
| --- | --- | --- |
| H.264（AVC） | 10 萬到 500 萬份 0.20 美元，以上 0.10 美元 | 每年前 10 萬份 |
| AAC | 前 50 萬份 0.98 美元，之後遞減；另外有一次的 15,000 美元（小公司 1,000） | 沒有看到 |

免費發佈的開源程式算不算、要不要先簽約，網頁上都沒有寫。

| 選項 | 播得了什麼 | 要做什麼 |
| --- | --- | --- |
| **都不帶**（選的） | VP9、Opus、MP3、FLAC、Vorbis、WAV；YouTube 可以，大部分的 MP4 和 HLS 不行 | `grempreg` 多編一份只有 VP9 和 Opus 的；machopo 一個 Cargo feature |
| H.264 用系統的，AAC 只帶 LC | macOS 上再加上大部分的 MP4；Windows 和 Linux 上只多了聲音 | 上面的，加上在 fork 裡關掉 HE-AAC；macOS 的小影片也交給系統。Windows 和 Linux 的 H.264 要自己寫解析（Chromium 的 `H264Decoder`） |
| 都帶 | 全部 | 不用改；風險最大 |

**硬體解碼不能代替軟體的**（2026-12-26 對過程式）：

- 只有畫面有硬體解碼，AAC 一律由 FFmpeg 在 CPU 上解。
- macOS 的 H.264 直接交給 VideoToolbox，不經過 FFmpeg。
- Windows 和 Linux 的由 FFmpeg 的 H.264 解碼器解析，再叫顯示卡的驅動解像素（`crates/media_ffmpeg/src/hardware.rs`）。FFmpeg 不帶 H.264，這兩個平台的硬體解碼也就沒有了。
- 小於 128×360 的影片、顯示卡不支援或出錯時，現在都退回軟體解；Linux 上還有驅動不會 H.264 的（`docs/limitations.md`）。
- Firefox 的 H.264 和 AAC 靠作業系統的解碼器，自己不帶。

**AAC-LC 的專利沒有定論**：Fedora 的 `fdk-aac-free` 只留 LC、拿掉 HE-AAC，Red Hat 的法務看過之後收了；Wikipedia 說 LC 在美國的專利已經過期。但是 Red Hat 的分析沒有公開，FFmpeg 的開發者質疑過。FFmpeg 的 `aac` 解碼器連 HE-AAC 都有，要只帶 LC 得改 fork。

其他：

- 只關掉 machopo 的開關不夠：FFmpeg 的解碼器都在一張表裡，照樣會連結進執行檔【推論】，所以要另外編一份。
- **`grempreg` 的 release 本身就是公開的、編好的 H.264 和 AAC**，自己編 machopo 的人都從那裡下載。RFC 0274 之後的 `machopo-v9.1-5` 沒有這兩種了；舊的四個還在，刪不刪在那份的「之後的可能」。
- Chromium 預設 `proprietary_codecs = false`、`ffmpeg_branding = "Chromium"`，不帶 H.264 和 AAC。Cisco 的 OpenH264 是另一種做法：由 Cisco 編好、付授權費，程式執行時才下載；只有 H.264。

## 換回舊版

nightly 和自己編的 machopo 用同一個 profile 的資料夾。新的版本升級過資料庫之後，舊的版本打開它會得到 `Newer` 的錯誤（`sql` 的 `migrate`；cache 的則是整份重來）。Cookie 的那時只放在記憶體裡，資料庫不動：看起來像登出了，換回新的版本就回來。所以找哪一天壞的時候要用 `--user-data-dir` 給它自己的資料夾，下載頁和 `nightly-builds` 的 README 都要寫。

## 參考資料

- [Console Allocation Policy](https://learn.microsoft.com/en-us/windows/console/console-allocation-policy)、[Application manifests](https://learn.microsoft.com/en-us/windows/win32/sbscs/application-manifests)
- Servo：https://servo.org/download/ 、https://github.com/servo/servo/blob/main/.github/workflows/release-github.yml 、https://github.com/servo/servo/blob/main/etc/ci/upload_nightly.py 、https://github.com/servo/servo-nightly-builds
- GitHub：[Release 的限制](https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases)、[latest 的連結](https://docs.github.com/en/repositories/releasing-projects-on-github/linking-to-releases)、[Releases 的 API](https://docs.github.com/en/rest/releases/releases)、[runner](https://docs.github.com/en/actions/reference/runners/github-hosted-runners)、[token 的種類](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens)
- Apple：[macOS 15 的 Gatekeeper](https://developer.apple.com/news/?id=saqachfa)、[Developer Program](https://developer.apple.com/programs/)、[Notarizing macOS software before distribution](https://developer.apple.com/documentation/security/notarizing-macos-software-before-distribution)、[Customizing the notarization workflow](https://developer.apple.com/documentation/security/customizing-the-notarization-workflow)、[Developer ID](https://developer.apple.com/support/developer-id/)
- Windows 的簽章：[SmartScreen 的信譽](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/smartscreen-reputation)、[Smart App Control](https://support.microsoft.com/en-us/windows/smart-app-control-frequently-asked-questions-285ea03d-fa88-4d56-882e-6698afdb7003)、[微軟的比較](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/code-signing-options)、[Artifact Signing](https://learn.microsoft.com/en-us/azure/artifact-signing/quickstart)、[Store 的規定](https://learn.microsoft.com/en-us/windows/apps/publish/store-policies)、[SignPath 的條件](https://signpath.org/terms)、[Certum 的開源憑證](https://shop.certum.eu/open-source-code-signing-on-simplysign.html)和[要的文件](https://support.certum.eu/en/code-signing-required-documents/)、[eSigner 的價錢](https://www.ssl.com/guide/esigner-pricing-for-code-signing/)
- 授權：LGPL 2.1 的全文在 `grempreg` 的 release 裡（`COPYING.LGPLv2.1`）、[FFmpeg 的說明](https://ffmpeg.org/legal.html)、[AVC](https://www.via-la.com/licensing-2/avc-h-264/)、[AAC](https://www.via-la.com/licensing-2/aac/)、[Chromium 的影音格式](https://www.chromium.org/audio-video/)、[OpenH264](https://www.openh264.org/)、[Firefox 的影音格式](https://support.mozilla.org/en-US/kb/audio-and-video-firefox)、[fdk-aac-free](https://packages.fedoraproject.org/pkgs/fdk-aac-free/fdk-aac-free/)、[Fraunhofer FDK AAC](https://en.wikipedia.org/wiki/Fraunhofer_FDK_AAC)、[FFmpeg 的質疑](https://ffmpeg.org/pipermail/ffmpeg-devel/2020-February/257322.html)
- [Chromium 的 snapshot](https://www.chromium.org/getting-involved/download-chromium/)

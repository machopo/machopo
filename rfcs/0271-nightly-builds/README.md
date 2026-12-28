# RFC 0271：每天編好的 machopo 和下載頁

- 開始日期：2026-12-26
- 狀態：✅ 已完成：2026-12-28
- 細節：`details.md`；進度和驗收：`progress.md`

## 摘要

每天把 `main` 編成 macOS arm64、Windows x86-64、Linux x86-64 三個平台的下載檔，試跑過之後，在獨立的 repo `machopo/nightly-builds` 發一個以日期命名的 GitHub Release。https://machopo.org/download/ 的連結固定指向最新的 Release，所以網站不用每天更新。做法照 Servo，但不用 S3。下載檔和自己編的是同一種 machopo：不帶 H.264 和 AAC 的解碼器，用系統的。

macOS 的下載檔有開發者的簽章，Apple 也公證過，第一次打開只問一次。Windows 的沒有簽章，會警告，之後再說（「之後的可能」）。

## 動機

做這份之前：

- 要用 machopo 只能自己編：要裝 Rust、Linux 上還要系統的標頭檔，第一次要編很久。只想試試看的人和想回報問題的人都被擋在外面。
- 沒有舊的版本可以拿，「哪一天開始壞的」只能自己一個一個 commit 編。
- CI 只在 Linux 上編 machopo，macOS 和 Windows 編不過時，要等有人在自己的機器上編才知道。

目標：

1. 三個平台各有一個下載檔，解開（或拖進 Applications）就能跑，不用另外裝東西；做不到的寫在下載頁上。
2. 每天自動更新，不用人動手；編不過或跑不起來的那天不發佈，下載頁停在前一個好的版本。
3. 每個版本都知道是哪個 commit 編的，舊的留著。
4. 發佈的東西符合裡面每個依賴的授權。

**不在範圍內**：

- machopo 自己更新自己。
- 正式的版本號和穩定版。
- 安裝程式（MSI、`.deb`、Flatpak、Homebrew）、macOS Intel、Linux arm64、Windows arm64：V8 和 FFmpeg 都沒有編好的這幾個平台。
- 設成系統的預設瀏覽器、開檔案的關聯。

要解決的 `docs/limitations.md` 裡的限制：無。

## 設計概要

**下載的人**打開 https://machopo.org/download/ ，看到三個平台的按鈕、這一版的日期和 commit、每個檔案的大小和 SHA-256，以及那個平台第一次打開要做什麼。按鈕的網址不會變，例如：

```
https://github.com/machopo/nightly-builds/releases/latest/download/machopo-aarch64-apple-darwin.dmg
```

**回報問題的人**跑 `machopo --version`，得到 `machopo 0.0.1 (nightly 2026-12-26, 946beb0c)`。要找哪一天壞的，到 `nightly-builds` 的 Releases 下載那幾天的來試。

**開發 machopo 的人**不用做任何事。某天沒有發佈時，看 `nightly-builds` 的 Actions 是哪個平台、哪一步失敗。改到打包的東西時，在主 repo 手動跑同一個 workflow，它只編和試跑、不發佈。

## 詳細設計

### 流程

主 repo 有一個 workflow `nightly-release.yml`；`nightly-builds` 只放一個很短的，定下每天幾點，呼叫主 repo 的那一個（`workflow_call`，已決定的事項第 7 條）。被呼叫的用的是呼叫那一方的 `GITHUB_TOKEN`，所以寫得進 `nightly-builds`，不用另外的鑰匙。和現有的 `nightly.yml`（每天的測試）分開：兩個的失敗要看的東西不一樣，也不用互相等。

```
prepare ──┬─ build macOS ───┐
          ├─ build Windows ─┼─ publish
          └─ build Linux ───┘
```

- **prepare**：定下日期（UTC）和 commit，傳給後面每一個 job。commit 是這份 workflow 自己的（`job.workflow_sha`），所以 workflow、打包的腳本和 machopo 一定是同一份。`main` 和上一個 Release 是同一個 commit 時，到這裡就結束；是別的 commit、但是那一天已經有 Release 時失敗。要附的原始碼也在這裡打包。日期只在這裡定一次：GitHub 的排程會晚好幾個小時才開始（`details.md` 的「開始時的情況」），各 job 自己看時間的話可能跨過午夜。
- **build**：每個平台編、打包、試跑，結果留成那次執行的 artifact。macOS 的打包完先換成我們的簽章、送 Apple 公證，再試跑簽好的（下面的「macOS 的簽章」）；呼叫的那一方給 `sign: true` 才簽，在主 repo 手動跑的不簽。
- **publish**：三個平台都成功才跑。它只下載 artifact 再建 Release，不 checkout 也不執行 machopo 的程式，因為只有它拿得到寫 `nightly-builds` 的權限。

先建 draft、傳完全部的檔案才發佈，所以 `latest` 是整份一次換過去，看不到傳到一半的；傳到一半失敗留下的 draft，再跑一次時刪掉重來。傳完之後先在 `nightly-builds` 的 `latest.txt` commit 這一版的日期和 machopo 的 commit，再發佈，tag 指到那個 commit：公開的 repo 60 天沒有活動，GitHub 會停掉它的排程。發佈時還是明確指定它是 latest。那個日期的 Release 已經有了就失敗，不覆蓋。

每天 01:23 UTC 開始，避開整點。Release 用開始那時的 UTC 日期命名，而 GitHub 的排程會晚好幾個小時（主 repo 的 `nightly.yml` 晚過 11 小時）：排在一天的開頭，晚了也不會跨到隔天、占掉隔天的名字。

### 編譯

- **profile**：用現有的 `perf`（ThinLTO、`codegen-units = 1`），和 machopo.org 上 Speedometer 量的是同一種程式。除錯資訊在打包時去掉，不影響最佳化。原本打算另外開一個 `dist` profile：它只差在不留除錯資訊，但是在 Windows 上那樣編就沒有 `.pdb`，之後看不懂當掉的地方。
- **函式的名字**：macOS 和 Linux 的留在執行檔裡，panic 的 backtrace 看得懂（macOS 上壓縮後多約 4 MB，`details.md` 的「大小」）。Windows 的只在 `.pdb` 裡，下載檔的 backtrace 沒有名字（panic 的檔案和行號照樣有），所以打包時另外留一份 `machopo-x86_64-pc-windows-msvc-symbols.zip`。
- **Linux 在最舊的 Ubuntu runner 上編**：連結到它的 glibc 的，在更新的發行版上都能跑；`grempreg` 的 CI 也是這個理由用 `ubuntu-22.04`。
- **不用 build cache**：主 repo 的 10 GB 已經滿了，再放會把 `ci.yml` 和 `nightly.yml` 的擠掉。
- **功能和自己編的一樣**（已決定的事項第 2 條）：H.264 和 AAC 用系統的解碼器，連結的 FFmpeg 只有 VP9 和 Opus（[RFC 0274](../0274-system-decoders/README.md)）。原本打算加一個照 Chromium 叫 `proprietary_codecs` 的 Cargo feature，下載檔關掉、另外連結一份 FFmpeg；RFC 0274 把解碼器整個拿掉之後就不用了。
- **版本**：workflow 用環境變數把日期和 commit 給編譯，`machopo --version` 和 CDP 的 `Browser.getVersion`（`revision`）說出來。自己編的只有版本號。

### 下載檔裡有什麼

| 平台 | 檔案 | 內容 |
| --- | --- | --- |
| macOS arm64 | `machopo-aarch64-apple-darwin.dmg` | `Machopo.app` 和指到 Applications 的連結 |
| Windows x86-64 | `machopo-x86_64-pc-windows-msvc.zip` | `machopo.exe` 和它要的 C runtime |
| Linux x86-64 | `machopo-x86_64-unknown-linux-gnu.tar.gz` | `machopo`、`.desktop`、圖示 |

- 檔名不帶日期，`latest/download/` 的網址才會固定。
- 每一份都有 `licenses/`：machopo 的、執行檔裡每個 crate 的、Rust 標準函式庫、V8、FFmpeg、ANGLE 和內建字型的授權全文；和一份 `README.txt`，寫明版本、FFmpeg 的 tag 和怎麼換掉它重新編。macOS 的兩樣都在 `Machopo.app` 的 `Contents/Resources`，`README.txt` 在 dmg 裡另外有一份。
- 每個 Release 另外有 `SHA256SUMS`，和 machopo、`grempreg` 在那個 commit 的原始碼：`machopo-source.tar.gz`、`grempreg-source.tar.gz`，由 `python3 scripts/dist.py sources` 包（下面的「授權」）。GitHub 自動附的原始碼是 `nightly-builds` 自己的，不算。
- 打包是 `python3 scripts/dist.py package`，在本機也能跑，workflow 只是叫它。少了任何一份授權、`--version` 說的不是這一天和這個 commit、Windows 的執行檔沒有圖示或 manifest、要的 C runtime 不是附上的那兩個，都停下來。

為了打包，`machopo` 多了幾樣東西：`--version`、圖示、macOS 的 `Info.plist`，和 Windows 上從檔案總管打開時不要跳出 console 視窗（從終端機跑時照樣要印得出來）：執行檔裡嵌一份 manifest，`consoleAllocationPolicy` 設成 `detached`（已決定的事項第 3 條）。自己編的也嵌，和圖示用同一份 Windows 的 resource。

### macOS 的簽章

`python3 scripts/dist.py sign <dmg>`，打包之後在同一台 runner 上跑（已決定的事項第 9、11 條）：

1. 憑證放進臨時建的 keychain，簽完連鑰匙一起刪掉，中間失敗也刪。
2. 用 Developer ID 重簽 `Machopo.app`，有 hardened runtime 和時間戳，entitlement 是 `resources/macos/machopo.entitlements` 的那兩個（第 12 條）；再包成 dmg，dmg 也簽。
3. 送 Apple 公證，准了才把 ticket 釘在 dmg 上，再用 `spctl` 問 Gatekeeper 對兩個怎麼說。都過了才換掉原來的檔案，所以沒有簽成的不會發出去。

- **鑰匙**在 `nightly-builds` 的 environment `signing`，只准那個 repo 的 `main` 用；只有這一步拿得到，log 裡沒有秘密，也沒有簽的人的名字。
- **自己打包的**用 ad-hoc 簽章，一樣有 hardened runtime 和那兩個 entitlement：試跑時受的限制和發佈的相同。
- 憑證 2028-01-27 到期，過了就沒有新版；怎麼換在 `docs/testing.md` 的「CI」。

### 發佈前的試跑

`python3 scripts/dist.py smoke <下載檔>`，在編它的 runner 上，像使用者一樣解開（macOS 是掛上 dmg、把 `.app` 複製出來）再跑裡面的 `machopo`，不是 `target/` 裡的。給它執行檔也可以。用 `scripts/bench/common.py` 的 pipe headless 開，sandbox 和 GPU process 照預設：

1. 一頁 JS：跑一段會進 JIT 的迴圈和一個小的 `WebAssembly` 模組，比對算出來的值；頁面只有一個底色，看截圖真的是那個顏色。
2. 一頁 wasm 腳本：用 `DOM.getDocument` 看它加的文字在不在文件裡。原本打算和存好的截圖比，但是三個平台畫出來的字不保證一樣；wasm 文件沒有 `Runtime`，而 `DOM` 讀得到。
3. `canPlayType()` 對 VP9 和 Opus 說可以。H.264 和 AAC 只印出來、不判斷：看那台 runner 的系統有沒有解碼器（`ubuntu-22.04` 的 `libavcodec` 是 58，machopo 用 60 以上的，所以沒有）。
4. 全程沒有 `Target.targetCrashed`，GPU process 沒有重開，`machopo` 自己正常結束。

**不能只看有沒有截到圖**：renderer 當掉時，截圖照樣成功，拍到的是「This page crashed」（實測遇到的，`details.md` 的「hardened runtime」）。

不等 `nightly.yml` 的結果：它 2026-12-16 到 12-26 的 11 次排程有 4 次失敗，等它的話三天就有一天沒有新版。nightly 本來就是「今天的 `main`」。

### 下載頁

在 `machopo.org` 的 repo，`src/pages/download/index.astro`，英文，導覽列多一項 Download。

- 連結寫死在 HTML 裡，沒有 JS 也能下載。
- 日期、commit、大小和 SHA-256 由頁面向 GitHub 的 API 讀（`/repos/machopo/nightly-builds/releases/latest`，允許跨網域，每個 IP 每小時 60 次）。讀不到就不顯示，連結不受影響。
- 照 user agent 把這個平台的排在前面。
- 寫明：這是每天自動編的實驗版本，不要當主要的瀏覽器；每個平台要什麼（Linux 要 Wayland）、第一次打開要做什麼；同時只能開一個 machopo（自己編的也算，共用 profile），已經開著時再打開不會有反應，要一起開就用 `--user-data-dir`；大部分的 MP4 要系統有 H.264 和 AAC 的解碼器：macOS 和一般的 Windows 都有，Windows 的 N 版要裝 Media Feature Pack，Linux 要裝 `libavcodec` 60 以上（Ubuntu 22.04 的太舊）。

### 授權

- **FFmpeg 是 LGPL 2.1，而且是靜態連結**：第 6 條要求拿到的人能改掉 FFmpeg 重新連結。machopo 全部開源，`GREMPREG_DIR` 也能換成自己編的 FFmpeg，所以用 6(a) 加 6(d)：在同一個地方（同一個 Release）提供兩邊的原始碼，附上授權全文和說明。
- **其他 crate**：都是寬鬆的授權或 MPL 2.0（16 個），附上全文和原始碼的位置就好。由 `scripts/licenses.py` 收，出現清單以外的授權、或找不到全文時打包失敗（`details.md` 的「授權」）。
- **ANGLE**（RFC 0273）：`mangle` 的 release 裡有整理好的 `LICENSES.txt`，照附。
- **H.264 和 AAC 有專利**，附授權檔解決不了，所以不帶解碼器（已決定的事項第 2 條）。

### 測試

- `dist.py`、`licenses.py`、`icon.py` 的單元測試（和 `scripts/` 裡其他工具一樣，不編 machopo）：少了授權檔、版本對不上時停下來；試跑遇到當掉的頁面會失敗；包起來的解得開；存著的圖示就是 `icon.py` 畫的。
- `machopo --version`、`Browser.getVersion`、Windows 執行檔裡的圖示和 manifest：`shell` 的測試。
- 簽章：單元測試用假的 macOS 工具，看 Apple 沒有准時原來的檔案還在、鑰匙有刪掉、log 裡沒有秘密。真的簽只有 CI 上做得到。
- workflow 本身：手動跑一次不發佈的。發佈先在 `nightly-builds` 上試過一次，確認完刪掉。
- **只能手動確認**：下載回來的檔案在乾淨的機器上打得開（Gatekeeper、SmartScreen、沒有裝開發工具的 Windows、別的 Linux 發行版），還有真的視窗。CI 的 runner 上只試 headless。
- 下載頁：在本機看有資料、API 讀不到、沒有 JS 三種情形。

### 分階段

1. **三個平台編得出來**：workflow 只編和試跑，不打包、不發佈；用現有的 `perf`；量時間、記憶體和大小。先做這個，是因為 macOS 和 Windows 從來沒有在 CI 上編過 machopo，macOS 的 runner 又只有 7 GB 記憶體；結果夠用（`details.md` 的「runner」）。做完停下來，等 RFC 0274 換好解碼器才接著做。
2. **打包**：`--version`、圖示、`.app`、Windows 的 console、`licenses/`、`dist.py package`；workflow 改成打包、試跑解開的。
3. **發佈和下載頁**：`nightly-builds`、寫入的權限、第一個 Release、machopo.org 的頁面、打開排程。
4. **macOS 的簽章**：Developer ID 和 notarization（已決定的事項第 9 條）。Windows 的原本也在這一段，沒有做（第 10 條）。

## 缺點

- **多一件每天會壞的事**：三個平台任何一個編不過就沒有新版，要有人看。
- **多一個 repo**，每天有沒有發佈要到那裡的 Actions 看。改得了主 repo 的 `main` 上這個 workflow 的人，就換得掉大家下載的執行檔。
- **有鑰匙要保管**：macOS 的憑證和公證用的 API key，簽的時候和別人的 build script 跑過的是同一台機器（已決定的事項第 11 條）。每年 99 美元，現在這張憑證只有 13 個月，到期前要換。
- **會有人拿它當真的瀏覽器用**，回報的問題會變多，安全問題也會有人受影響。
- **播不播得了 MP4 和 HLS 看那台電腦**（主要是 Linux），有人回報影片的問題時要先問系統和裝了哪一版的 `libavcodec`。
- **Windows 會警告**，使用者要自己放行；Windows 11 開著 Smart App Control 的打不開。
- **發佈編好的程式有法律上的責任**（LGPL、專利），只發佈原始碼時沒有那麼直接。

## 理由和其他做法

- **檔案放哪裡**：選獨立的 repo（已決定的事項第 1 條）。主 repo 的滾動 tag、主 repo 每天一個 prerelease、S3 或 R2 的比較在 `details.md` 的「檔案放哪裡」。
- **網站怎麼知道有新版**：選固定的連結加上頁面自己讀 API。不選由 workflow 改 `machopo.org` 的 repo：要多一個 repo 的寫入權限，每天多一個 commit，還會和量測那台機器的 `metrics.py publish` 搶著 push。
- **有一個平台失敗時照樣發其他的**：不選。`latest` 裡少一個檔案，那個平台的連結就是 404；停在前一天的比較好。
- **不做**：想試的人繼續自己編，macOS 和 Windows 編不過繼續靠人發現。

## 先例

- **Servo**：每天一次，各平台編好後在 `servo/servo-nightly-builds` 開以日期命名的 Release，另外傳到 S3，下載頁的連結是 S3 上固定的路徑。照做：獨立的 repo、日期當 tag、先 draft 再發佈、不等測試、有平台失敗就不當 latest。不照做：S3（GitHub 的 `latest/download/` 就是固定的網址）；頁面上不寫是哪一天的。
- **Chromium**：每個 revision 一個資料夾放在公開的 bucket，`LAST_CHANGE` 指到最新的，也是每一版都留、再有一個指標。它預設不帶 H.264 和 AAC（`proprietary_codecs = false`），Google Chrome 才有。

## 已決定的事項

1. **下載檔放在獨立的 repo，照 Servo，每天一個以日期命名的 Release**（2026-12-26）。舊的留著，能找出是哪一天壞的；整份一次換過去；主 repo 的 Releases 和 tag 不會每天多一個。不選主 repo 的滾動 `nightly` tag：不用另外的權限、最簡單，但沒有舊版，檔案一個一個覆蓋時新舊會混在一起。不選 S3 或 R2：多一份費用和鑰匙，現在用不到。
2. **下載檔不帶 H.264 和 AAC 的解碼器，用系統的，和自己編的一樣**（2026-12-26，2026-12-27 照 RFC 0274 的結果改）。兩種都有專利，已經發出去的收不回來。原本決定下載檔完全沒有這兩種（照 Chromium 的預設，硬體解的 H.264 也不用），自己編的才有；因為那樣播不了大部分的 MP4 和 X 的影片，又要一直顧兩種 build，所以這份停在第 1 段，先做 RFC 0274，讓三個平台都改用系統的解碼器。不選「H.264 用系統的、AAC 只帶 LC」：AAC-LC 的專利沒有定論。不選都帶：風險最大。代價是 Linux 上沒有裝 `libavcodec` 60 以上的播不了；YouTube 有 VP9 和 Opus，不受影響。2026-12-26 的比較在 `details.md` 的「H.264 和 AAC」。
3. **Windows 的 console 用 manifest 的 `consoleAllocationPolicy`**（2026-12-27）。machopo 照舊是 console 程式，只是請 Windows 不要自動開 console：從檔案總管打開不跳視窗，從終端機跑和現在一樣，renderer 和 GPU process 印的也看得到，不用改程式，也不用 `unsafe`。不選 Chrome 和 Firefox 的做法（視窗程式，需要時用 `AttachConsole` 接回去）：PowerShell 不等它結束，輸出和提示字元混在一起，子 process 印的要另外處理；machopo 現在主要是開發的人從終端機開。之後一般的使用者多了，再換過去不難。不選 Servo 的做法（先有 console 再 `FreeConsole`）：會閃一下，之後開子 process 會失敗。代價是要 Windows 11 24H2 以上，更舊的照舊多一個視窗，不另外處理；還有從檔案總管打開時，印出來的錯誤沒有地方看。試的結果在 `details.md` 的「Windows 的 console」。
4. **profile 和自己編的 machopo 共用**（2026-12-27），照現在的，和 Servo 一樣；登入狀態是同一份。不選分開（下載檔用 `machopo Nightly`，照 Chrome 的每一種 channel 各有自己的）。代價是兩種不能同時開，要用 `--user-data-dir` 給其中一個別的資料夾；還有下載檔升級過資料庫之後，比較舊的版本打不開它（`details.md` 的「換回舊版」）。
5. **已經有一個 machopo 開著、又從檔案總管打開一次時，先不處理**（2026-12-27）：印在終端機就結束，照現在的，從檔案總管看起來什麼都沒發生，下載頁寫明。其他啟動失敗的原因也一樣，要從終端機跑才看得到。不選跳出訊息窗（建議的），也不選照 Chrome 交給已經開著的那個。
6. **圖示是橘底白色的 M**（2026-12-27），照網站上現在的那個，用幾何圖形畫，不用字型。在 16 像素也看得清楚，之後隨時能換。不選分頁列裡的 M（小尺寸要另外畫）和深色底、折起來的 M（網站要跟著換）。
7. **由 `nightly-builds` 每天呼叫主 repo 的 workflow，不用鑰匙**（2026-12-28）。被呼叫的 workflow 用呼叫那一方的權限，只有 publish 那個 job 拿得到寫入的；沒有東西可以外洩，也沒有要換的。不選 GitHub App（2026-12-26 的看法）：要保管一把不會過期的私鑰。不選 PAT（Servo）：綁在一個人的帳號上，組織預設最長 366 天，忘了換就停。原本不選「workflow 放在 `nightly-builds`」，是因為打包的改動和程式不在同一個 commit；只把排程放過去就沒有這個問題。代價是執行紀錄在另一個 repo，還有它的排程會因為 60 天沒有活動被停掉，所以每次發佈都 commit 一行。比較在 `details.md` 的「怎麼寫另一個 repo」。
8. **macOS 等不到 runner 的那天就沒有新版**（2026-12-28），一天只排一次，和 Servo 一樣；下載頁停在前一個好的版本。要補的話，在 `nightly-builds` 的那次執行按「Re-run failed jobs」：只重編失敗的平台，成功就接著發佈（試過，`progress.md` 的「做過的檢查」）。不選一天排三次、發過了就結束（建議的）：真的編不過的那天會失敗三次。不選另外一個 workflow 只重跑 macOS：要多給它重跑的權限，也最難測。代價是缺版的日子比較多（`details.md` 的「runner」）。
9. **macOS 的下載檔用 Developer ID 簽章，再送 notarization**（2026-12-28），用個人的 Apple Developer Program 帳號，每年 99 美元。第一次打開只問一次要不要開，不用再到「系統設定」放行；每天的簽章是同一個身分，更新後 Keychain 應該不會再問密碼【推論，還沒有試】。不選維持 ad-hoc（Servo 的做法）：不用付錢、不用保管鑰匙，但是每個人第一次都要自己放行。代價是有了要保管的鑰匙（到這裡為止沒有）、開發者的本名會寫在簽章裡，還有每天多等 Apple 一次，它出問題的那天就沒有新版。
10. **Windows 的不在這份做，列為之後的可能**（2026-12-28）。同一天先決定的是等 macOS 做好接著做，macOS 做好之後改成這份到這裡結束。要做的話用那時選好的 Certum 的開源憑證，雲端的那一種，一年 49 歐元。馬上有的好處是 Smart App Control 不會因為沒有簽章就擋下來；SmartScreen 的警告照樣會有，要等這個身分累積信譽。不做的代價是這兩種都照舊。不選 Artifact Signing：個人只限美國和加拿大。不選 SignPath：每次發佈都要人核准，每天自動發的做不到。不選 Microsoft Store：規定瀏覽器要用 Chromium 或 Gecko 的引擎。SSL.com 的個人憑證留作備案：官方支援自動簽，但是一年約 430 美元。買之前要先問 Certum 准不准程式自動登入。比較在 `details.md` 的「Windows 的簽章」。
11. **macOS 在編它的那一台 runner 上簽**（2026-12-28），打包完接著做，用 Apple 自己的 `codesign` 和 `notarytool`。先選的是另一台只負責簽的 macOS 的 runner，同一天真的簽過一次就改了：那一台連續三次各等 15 分鐘都沒有機器，第四次才有，每天要等兩台的話，很多天不會有新版。代價是鑰匙和別人的程式在同一台：編 machopo 會跑幾百個依賴的 build script，有問題的那一個能留下程式，等簽章時偷走鑰匙，放在最後幾步也擋不住；被偷的話，別人能用我們的身分簽東西，而撤銷憑證會讓簽過的每一版都打不開。只有簽章那一步拿得到鑰匙，Windows 和 Linux 的 job 都不在那個 environment 裡。不選 Intel 的 macOS 的 runner 只負責簽（建議的）：鑰匙碰不到別人的程式，但是還是要等兩台，簽完也不能試跑。不選在 Linux 上用 `rcodesign`：要多信任一個第三方工具，dmg 也要換做法。沒有簽成、或 Apple 沒有准的那天就沒有新版，和第 8 條一樣。比較在 `details.md` 的「macOS 的簽章和 notarization」。
12. **hardened runtime 的 entitlement 兩個都給**（2026-12-28）：`allow-jit`（V8）和 `allow-unsigned-executable-memory`（wasmtime）。不用改程式，在 runner 上試過；下載檔原本完全沒有 hardened runtime，所以比原本嚴。不選先改我們的 wasmtime 的 fork，讓它用 `MAP_JIT`、拿掉第二個：和 Chromium 的 renderer 一樣嚴，但是要多改 fork、只能在 Mac 上試，簽章會跟著晚。代價是整個執行檔都放寬，Browser 也是：有記憶體漏洞時，寫進一般記憶體的東西可以改成能執行的。

## 待決定

無。

## 之後的可能

- **Windows 的簽章**（已決定的事項第 10 條）。開始時要知道的：
  - 先寫信問 Certum 准不准程式每天自動登入、簽章，要由 machopo 的人去問。不准的話憑證買了也用不上，備案是 SSL.com，一年約 430 美元。
  - 用哪個工具簽還沒有選，自動登入的都不是官方的；價錢和條件會變，要重查（`details.md` 的「Windows 的簽章」）。
  - 鑰匙放在 `nightly-builds` 的 environment、只給簽章那一步，照 macOS 的做法。
- 讓我們的 wasmtime 的 fork 用 `MAP_JIT` 配置程式碼的記憶體，拿掉 `allow-unsigned-executable-memory`（已決定的事項第 12 條）。
- 啟動失敗時不是從終端機開的，就跳出訊息窗說原因；已經有一個開著時，照 Chrome（`ProcessSingleton`）交給它開新分頁。
- 用 `actions/attest-build-provenance` 證明檔案是這個 repo 的 CI 編的。
- machopo 自己檢查有沒有新版。
- 正式的版本、Homebrew、Flatpak、winget。
- 當掉時的回報：留著每一版的除錯資訊。
- 用這些舊版自動找出是哪一天壞的（Chromium 的 `bisect-builds.py`）。

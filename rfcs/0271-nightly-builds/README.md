# RFC 0271：每天編好的 machopo 和下載頁

- 開始日期：2026-12-26
- 狀態：🚧 已排程：2026-12-26（第 1 段之後停下來等 RFC 0274，2026-12-27 接著做）
- 細節：`details.md`；進度和驗收：`progress.md`

## 摘要

每天把 `main` 編成 macOS arm64、Windows x86-64、Linux x86-64 三個平台的下載檔，試跑過之後，在獨立的 repo `machopo/nightly-builds` 發一個以日期命名的 GitHub Release。machopo.org 加一頁 `/download/`，連結固定指向最新的 Release，所以網站不用每天更新。做法照 Servo，但不用 S3。發佈的版本不帶 H.264 和 AAC。

## 動機

- 現在要用 machopo 只能自己編：要裝 Rust、Linux 上還要系統的標頭檔，第一次要編很久。只想試試看的人和想回報問題的人都被擋在外面。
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

**開發 machopo 的人**不用做任何事。某天沒有發佈時，看 Actions 的 `Nightly release` 是哪個平台、哪一步失敗。改到打包的東西時，手動跑同一個 workflow，它只編和試跑、不發佈。

## 詳細設計

### 流程

主 repo 加一個 workflow `nightly-release.yml`。和現有的 `nightly.yml`（每天的測試）分開：兩個的失敗要看的東西不一樣，也不用互相等。

```
prepare ──┬─ build macOS ───┐
          ├─ build Windows ─┼─ publish
          └─ build Linux ───┘
```

- **prepare**：定下日期（UTC）和 commit，傳給後面每一個 job。`main` 和上一個 Release 是同一個 commit 時，到這裡就結束。日期只在這裡定一次：GitHub 的排程會晚好幾個小時才開始（`details.md` 的「現況」），各 job 自己看時間的話可能跨過午夜。
- **build**：每個平台編、打包、試跑，結果留成那次執行的 artifact。
- **publish**：三個平台都成功才跑。它只下載 artifact 再建 Release，不 checkout 也不執行 machopo 的程式，因為只有它拿得到寫 `nightly-builds` 的權限。

先建 draft、傳完全部的檔案才發佈，所以 `latest` 是整份一次換過去，看不到傳到一半的。發佈時明確指定它是 latest：GitHub 的「最新」照 `created_at` 排，那是 tag 指到的 commit 的時間，而 `nightly-builds` 的 tag 全都指到同一個 commit。那個日期的 Release 已經有了就失敗，不覆蓋。

排程在 `nightly-builds` 建好、第一次手動發佈成功之後才打開。

### 編譯

- **profile**：新的 `dist`，繼承 `perf`（ThinLTO、`codegen-units = 1`），所以和 machopo.org 上 Speedometer 量的是同樣最佳化的程式。去掉除錯資訊、留下函式的名字，panic 的 backtrace 才看得懂（macOS 上壓縮後多約 4 MB，`details.md` 的「大小」）。
- **Linux 在最舊的 Ubuntu runner 上編**：連結到它的 glibc 的，在更新的發行版上都能跑；`grempreg` 的 CI 也是這個理由用 `ubuntu-22.04`。
- **不用 build cache**：主 repo 的 10 GB 已經滿了，再放會把 `ci.yml` 和 `nightly.yml` 的擠掉。
- **不帶 H.264 和 AAC**（已決定的事項第 2 條）：一個 Cargo feature，照 Chromium 叫 `proprietary_codecs`，自己編的預設打開，`dist` 關掉。關掉時 `canPlayType()` 和 `MediaSource.isTypeSupported()` 對這兩種說不行，硬體的 H.264（macOS 的 VideoToolbox 也是）不用，連結的 FFmpeg 換成只有 VP9 和 Opus 的那一份，由 `grempreg` 多編。
- **版本**：workflow 用環境變數把日期和 commit 給編譯，`machopo --version` 和 CDP 的 `Browser.getVersion`（`revision` 現在是空的）說出來。自己編的只有版本號。

### 下載檔裡有什麼

| 平台 | 檔案 | 內容 |
| --- | --- | --- |
| macOS arm64 | `machopo-aarch64-apple-darwin.dmg` | `Machopo.app` 和指到 Applications 的連結 |
| Windows x86-64 | `machopo-x86_64-pc-windows-msvc.zip` | `machopo.exe` 和它要的 C runtime |
| Linux x86-64 | `machopo-x86_64-unknown-linux-gnu.tar.gz` | `machopo`、`.desktop`、圖示 |

- 檔名不帶日期，`latest/download/` 的網址才會固定。
- 每一份都有 `licenses/`：machopo 的、所有 crate 的、V8 和 FFmpeg 的授權全文，和一份寫明 commit、FFmpeg 的 tag 和怎麼換掉它重新編的說明。
- 每個 Release 另外有 `SHA256SUMS`，和 machopo、`grempreg` 在那個 commit 的原始碼（下面的「授權」）。GitHub 自動附的原始碼是 `nightly-builds` 自己的，不算。
- 打包和試跑寫在 `scripts/dist.py`，在本機也能跑，workflow 只是叫它。

為了打包，`machopo` 要多幾樣東西：`--version`、圖示、macOS 的 `Info.plist`，和 Windows 上從檔案總管打開時不要跳出 console 視窗（從終端機跑時照樣要印得出來）。

### 發佈前的試跑

`python3 scripts/dist.py smoke <執行檔>`，在編它的 runner 上，跑從下載檔解開來的（不是 `target/` 裡的；第 1 段還沒有打包，先跑 `target/` 裡的）。用 `scripts/bench/common.py` 的 pipe headless 開，sandbox 和 GPU process 照預設：

1. 一頁 JS：跑一段會進 JIT 的迴圈和一個小的 `WebAssembly` 模組，比對算出來的值；頁面只有一個底色，看截圖真的是那個顏色。
2. 一頁 wasm 腳本：用 `DOM.getDocument` 看它加的文字在不在文件裡。原本打算和存好的截圖比，但是三個平台畫出來的字不保證一樣；wasm 文件沒有 `Runtime`，而 `DOM` 讀得到。
3. `canPlayType()` 對 H.264 和 AAC 說不行，對 VP9 和 Opus 說可以：發佈的真的是關掉的那一種。
4. 全程沒有 `Target.targetCrashed`，GPU process 沒有重開，`machopo` 自己正常結束。

**不能只看有沒有截到圖**：renderer 當掉時，截圖照樣成功，拍到的是「This page crashed」（實測遇到的，`details.md` 的「hardened runtime」）。

不等 `nightly.yml` 的結果：它 2026-12-16 到 12-26 的 11 次排程有 4 次失敗，等它的話三天就有一天沒有新版。nightly 本來就是「今天的 `main`」。

### 下載頁

在 `machopo.org` 的 repo，`src/pages/download/index.astro`，英文，導覽列多一項 Download。

- 連結寫死在 HTML 裡，沒有 JS 也能下載。
- 日期、commit、大小和 SHA-256 由頁面向 GitHub 的 API 讀（`/repos/machopo/nightly-builds/releases/latest`，允許跨網域，每個 IP 每小時 60 次）。讀不到就不顯示，連結不受影響。
- 照 user agent 把這個平台的排在前面。
- 寫明：這是每天自動編的實驗版本，不要當主要的瀏覽器；每個平台要什麼（Linux 要 Wayland）、第一次打開要做什麼；沒有 H.264 和 AAC，所以大部分的 MP4 播不了，要的話自己編。

### 授權

- **FFmpeg 是 LGPL 2.1，而且是靜態連結**：第 6 條要求拿到的人能改掉 FFmpeg 重新連結。machopo 全部開源，`GREMPREG_DIR` 也能換成自己編的 FFmpeg，所以用 6(a) 加 6(d)：在同一個地方（同一個 Release）提供兩邊的原始碼，附上授權全文和說明。
- **其他 crate**：都是寬鬆的授權或 MPL 2.0（16 個），附上全文和原始碼的位置就好。
- **H.264 和 AAC 有專利**，附授權檔解決不了，所以不帶（已決定的事項第 2 條）。

### 測試

- `dist.py` 的單元測試（和 `scripts/` 裡其他工具一樣，不編 machopo）：少了授權檔、版本對不上時停下來；試跑遇到當掉的頁面會失敗。
- `machopo --version` 和 `Browser.getVersion`：`shell` 的測試。
- `proprietary_codecs` 關掉時：`media` 回答哪些格式的測試，和那一份 FFmpeg 裡真的找不到 H.264 和 AAC 的解碼器。CI 平常只編打開的，關掉的由這個 workflow 每天編。
- workflow 本身：手動跑一次不發佈的。發佈先在 `nightly-builds` 上試一次，確認完刪掉。
- **只能手動確認**：下載回來的檔案在乾淨的機器上打得開（Gatekeeper、SmartScreen、沒有裝開發工具的 Windows、別的 Linux 發行版），還有真的視窗。CI 的 runner 上只試 headless。
- 下載頁：在本機看有資料、API 讀不到、沒有 JS 三種情形。

### 分階段

1. **三個平台編得出來**：workflow 只編和試跑，不打包、不發佈；用現有的 `perf`；量時間、記憶體和大小。macOS 和 Windows 從來沒有在 CI 上編過 machopo，macOS 的 runner 只有 7 GB 記憶體，ThinLTO 可能不夠。這一段的結果可能改變後面的設計。
2. **打包**：`proprietary_codecs` 和 `grempreg` 多編的那一份、`dist` profile、`--version`、圖示、`.app`、Windows 的 console、`licenses/`、`dist.py`。
3. **發佈和下載頁**：`nightly-builds`、寫入的權限、第一個 Release、machopo.org 的頁面、打開排程。
4. **簽章**：macOS 的 Developer ID 和 notarization；Windows 的看那時的情況。

## 缺點

- **多一件每天會壞的事**：三個平台任何一個編不過就沒有新版，要有人看。
- **多一個 repo 和一把能寫它的鑰匙**要保管。拿到鑰匙的人能換掉大家下載的執行檔。
- **會有人拿它當真的瀏覽器用**，回報的問題會變多，安全問題也會有人受影響。
- **下載的版本播不了大部分的 MP4 和 HLS**，和自己編的不一樣，有人回報影片的問題時要先問是哪一種。
- **多一種 build 要顧**：平常開發和 CI 測的都是有 H.264 和 AAC 的那一種。
- **第 4 段之前，macOS 和 Windows 都會警告**，使用者要自己放行。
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
2. **發佈的版本不帶 H.264 和 AAC，三個平台都一樣，硬體解的 H.264 也不帶**（2026-12-26）。照 Chromium 的預設。兩種都有專利，已經發出去的收不回來，之後要加隨時可以加。不選「H.264 用系統的、AAC 只帶 LC」：只有 macOS 的 H.264 現在就能完全不經過 FFmpeg，Windows 和 Linux 要先自己寫解析，AAC-LC 的專利也沒有定論。不選都帶：風險最大。代價是大部分的 MP4 和 HLS 播不了；YouTube 有 VP9 和 Opus，不受影響。自己編的照舊兩種都有。比較在 `details.md` 的「H.264 和 AAC」。

## 待決定

第 3 段之前：

1. **怎麼寫 `nightly-builds`**。2026-12-26 的看法：GitHub App，只裝在那個 repo、只給 contents 的寫入，鑰匙放在只有 `main` 能用的 environment 裡。另外兩種是有期限的 PAT，和把 workflow 放在 `nightly-builds` 裡（完全不用鑰匙，但是打包和程式不在同一個 commit 裡改）。

第 2 段之前：

2. **圖示**：machopo 現在沒有，網站上用的是字母 M。要有人設計或選一個。
3. **Windows 的 console** 怎麼處理，和 **profile 要不要和自己編的 machopo 分開**（現在共用同一個資料夾，也只能同時開一個）。

第 4 段之前：

4. **要不要付 Apple 每年 99 美元**。沒有 Developer ID 時，macOS 15 以後使用者要到「系統設定」放行；每天的簽章都不同，Keychain 多半每次更新後都會再問一次密碼。

用實測回答的（第 1 段）：三個平台各要多久、macOS 的 7 GB 夠不夠、Windows 的執行檔要帶哪些 DLL、`ubuntu-22.04` 上編不編得過。

## 之後的可能

- 讓發佈的版本播得了 MP4：macOS 的 H.264 交給系統，Windows 和 Linux 自己寫解析、只用顯示卡解；AAC 用系統的或只帶 LC（`details.md` 的「H.264 和 AAC」）。
- 用 `actions/attest-build-provenance` 證明檔案是這個 repo 的 CI 編的。
- machopo 自己檢查有沒有新版。
- 正式的版本、Homebrew、Flatpak、winget。
- 當掉時的回報：留著每一版的除錯資訊。
- 用這些舊版自動找出是哪一天壞的（Chromium 的 `bisect-builds.py`）。

# RFC 0294 的進度：Linux 的 Flatpak

開始日期：2027-01-02

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 裝得起來：`dist.py flatpak` 和 `try-flatpak`、app ID、聲音直接接、那句提醒；本機試 | ✅ 完成 | 2027-01-02 |
| 1. 裝得起來：在 GitHub 的 `ubuntu-24.04` 上試 | ✅ 完成 | 2027-01-02 |
| 2. 每天發佈：合併三天的庫（`dist.py flatpak-site`），workflow 分成簽、試、發佈、放上 Pages | ✅ 完成 | 2027-01-02 |
| 2. 每天發佈：鑰匙、Pages 的網域、DNS | ✅ 完成 | 2027-01-02 |
| 2. 每天發佈：拿掉 `.tar.gz`（已決定的事項第 4 條） | ✅ 完成 | 2027-01-02 |
| 2. 每天發佈：`nightly.yml`、第一次真的發佈、下載頁 | 進行中：都上線了、裝得起來；隔天的更新還沒有試 | |
| 3. 實機：SteamOS、NVIDIA | 未開始 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 從 `.flatpakref` 裝得起來，JS、WebAssembly、H.264、AAC、VP9、Opus、GPU process 都好 | `dist.py try-flatpak` |
| Discover 和「軟體」讀得到名稱、說明和圖示 | `dist.py try-flatpak` 看它們讀的檔案；樣子在第 2 段發佈之後人看一次 |
| cookie 和 localStorage 關掉再開還在 | `dist.py try-flatpak` |
| 開著時更新得到，照樣開得了新的分頁 | `dist.py try-flatpak` |
| 換鑰匙不中斷；別人簽的和被改過的不收 | `dist.py try-flatpak` |
| 移除得掉 | `dist.py try-flatpak` |
| 權限就是說好的五個，內容就是編出來的 | `dist_test.py`（`LayOut`） |
| 聲音直接接 PulseAudio | 第 1 段：開視窗播，看系統說是誰在播 |
| 視窗的 app ID 是 Flatpak 的名稱 | `shell` 的 `windows_are_named_as_their_desktop_entry`；第 1 段開視窗看過 |
| 裝不起來的那天不發佈 | `dist_test.py`（`Release`：`publish` 等 `try-flatpak`） |

## 做過的檢查

### 第 1 段（2027-01-02，Fedora 45，Radeon 890M，Flatpak 1.18.6）

- **做出來的**：`MACHOPO_NIGHTLY=2027-01-02 MACHOPO_COMMIT=ebddab58` 打包的 `.tar.gz` 69,491,708 bytes，Flatpak 的庫 71,710,720 bytes，做一次約 3 秒。
- **真的試過**：`dist.py try-flatpak` 全過。第一次要下載 runtime，這次的網路 15 秒；之後一次約 30 秒。
- **Ubuntu 24.04 的容器**（Flatpak 1.14.6，gnome-keyring，沒有顯示卡，用 runtime 的 llvmpipe）：全過，50 秒，用的是 2027-01-01 的每日版。容器有特權，所以 GitHub 上開不開得了 namespace 要另外看（下一條）。
  - Ubuntu 上要另外裝 `librsvg2-common`：沒有它，Flatpak 看不懂 SVG 的圖示，不肯做。
  - Flatpak 安裝程式時要連 system bus，容器裡要自己開一個。
- **GitHub**（`ubuntu-24.04`，`nightly-release.yml` 在 `0294` 的 `2f2a43916` 手動跑，不發佈）：全過。Flatpak 開得了 namespace，沒有顯示卡也能跑，不用改系統的設定。整個 job 2 分鐘：裝工具 32 秒，做 10 秒，試 76 秒（含下載 runtime）。三個平台的打包和同一個 commit 的 CI（lint、test）也都過。
- **試裝抓不抓得到**：真的做出兩種壞的。沒有鑰匙圈的權限：重開之後 cookie 不見。沒有網路的權限：wasm 的頁面載入不了。
- **聲音**：開視窗播 `flash-and-beep.mp4`，系統說播的是 `cpal-pulseaudio`；之前是 `ALSA plug-in [machopo]`。給不給 cookie 各跑一次，只差在這裡。
- **視窗**：`WAYLAND_DEBUG=1` 看到 Flatpak 裡 `set_app_id("org.machopo.Machopo.Nightly")`，直接跑是 `set_app_id("machopo")`。終端機印的是 Flatpak 的那一句。
- **`mailto:`**：用假的 portal 試，runtime 的 `xdg-open` 把 `mailto:a@example.com` 交給 `OpenURI`。沒有在 machopo 裡按過。
- **Discover 和「軟體」**：它們讀的那份目錄在、`appstreamcli validate` 過、`flatpak search` 找得到。想把「軟體」畫進瀏覽器來看，視窗沒有出來，所以樣子還沒有看過。
- **出過的錯**：
  - 試鑰匙圈的第一個做法（還在寫草稿時）讓暫時的 `oo7-daemon` 佔走了登入的那一個的 socket。現在它在看不到 `/run/user` 的地方跑。
  - 沒有視窗的 machopo 預設不寫個人資料，所以試 cookie 時要給 `--user-data-dir`。
- **測試**：`dist_test.py` 74 個（新的 23 個），`shell` 新的 3 個。
- **mutation test**：`mutants.toml` 26 個全抓到。
- **跑過的檢查**：`cargo test --workspace` 12884 個全過；八個 `sanity.py`、fmt、clippy、`protocol_overview.py --check` 都過。`test.py scenarios --window` 154 個過 153 個，失敗的 `backgrounds` 在 `main` 上也失敗。

### 第 2 段（2027-01-02）

- **合併三天的庫**：做了三天份的，`dist.py flatpak-site` 合成一個 213,710,924 bytes 的網站，從本機的伺服器給 Flatpak。從第 1 天更新得到第 3 天；第 2 天和第 1 天也都退得回去。只放第 3 天的話，要第 2 天的會得到 404。
- **workflow**：`actionlint` 剩下的是它不認得的 `job.workflow_*` 和一條原本就有的建議。分開之後的在 `nightly-builds` 上跑過一次（53291722841，`42ebe0cad`，不發佈），全部通過，35 分鐘；簽 41 秒，試裝 2 分 16 秒。
- **真的鑰匙簽的**：下載那一次做的，只給 Flatpak 使用者的公鑰，裝得起來、跑得動；只給另一把的，說找不到公鑰，不裝。
- **產生鑰匙的步驟**：產生、備份、從備份還原，用一把丟掉的鑰匙和假的密碼視窗照著跑過；`gh` 的那幾行沒有。原本的寫法在讀回備份時不會再問密碼，所以加了 `--no-symkey-cache`。
- **鑰匙**：使用者照步驟做好，指紋 `A3EE C078 A07F 1578 770A  A9AC EB92 E081 471B 71ED`。匯出的檔案裡沒有私鑰，`linux-signing` 只准 `main` 用。
- **網域**：先在 `nightly-builds` 的 Pages 設 `pkg.machopo.org`，再加 DNS；`http://pkg.machopo.org/` 由 GitHub 回答（404，還沒有東西）。憑證等了 27 分鐘沒有發：GitHub 只在設網域的那一刻查 DNS，那時還沒有。把網域拿掉、再設一次同樣的，不到半分鐘就發了（Let's Encrypt，2027-04-02 到期）。下次先加 DNS 再設網域。
- **下載頁**：在本機編過，寬和窄的各截圖看過一次。裡面的 `.flatpakref` 是用 `dist.py` 的 `flatpakref` 和使用者給的公鑰做的，和真的鑰匙簽出來的那一次做的一模一樣。
- **測試**：`dist_test.py` 79 個通過；mutation test 35 個（第 1 段的 26 個和新的 9 個）全抓到。
- **rebase 到 `main`（`c41fb3a94`）**：RFC 0293 同一天拿掉了 Windows 的 zip，`dist.py` 和 workflow 有衝突，解完再用真的 Flatpak 跑一次 `try-flatpak`，全過。`cargo test --workspace` 12960 個全過（在 `9d0df5d9c` 上跑的，之後的兩個 commit 沒有動 Rust）；clippy、fmt、八項 `sanity.py`、`protocol_overview.py --check` 都過。clippy 先抓到一個 `main` 上就有的：一個測試建的 texture 沒有註明不用算，補了。
- **第一次真的發佈**（53300342109，`6b62b0721`，手動開始，35 分鐘）：Release 和 https://pkg.machopo.org 都有了。從 `.flatpakref` 裝，Fedora 45（Flatpak 1.18.6）8 秒（runtime 已經有），乾淨的 Ubuntu 24.04 容器（1.14.6）連 runtime 23 秒；兩邊都裝得起來、`smoke` 全過、有 H.264 和 AAC。下載頁接著放上去，照頁面上的那一行從 machopo.org 裝也成功。
- **同一天發第二次**：workflow 一天只發一個，所以先把當天原本的 Release 改名，新的成功之後才刪；直接刪的話，發佈前 `latest` 是前一天的，那天沒有 Windows 的安裝程式，下載頁的連結會斷。

### 拿掉 `.tar.gz`（2027-01-02）

- **真的做一次**（`9e854913f` 加上這次的改動）：`dist.py package` 編 5 分 38 秒，交給簽的那一包 222,300,160 bytes，Flatpak 的庫 75,028,480 bytes；`try-flatpak` 全過。
- **裝舊的一天**：Release 的說明裡的兩行，沒裝過、蓋過從另一個庫裝的、換回那個庫的，都成功。
- **家目錄的檔案**：Flatpak 裡開 `file:` 的頁面會說找不到；加 `--filesystem=home:ro` 就打得開。
- **同時開兩個**：第二個的 `--user-data-dir` 要在 `~/.var/app/org.machopo.Machopo.Nightly/` 底下，試過。
- **測試**：`dist_test.py` 78 個通過；mutation test 40 個全抓到。
- **在 GitHub 上**（53304819505，`0294`，不發佈）：Linux 在 `ubuntu-24.04` 上編好、打包好。macOS 等了 15 分鐘排不到機器，被 GitHub 取消，後面的兩個 job 就沒有跑；拿那一次編好的，在乾淨的 Ubuntu 24.04 容器裡跑同樣的兩行指令（`flatpak --throwaway-key`、`try-flatpak`），全過。

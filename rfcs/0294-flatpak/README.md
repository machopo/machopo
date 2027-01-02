# RFC 0294：Linux 的 Flatpak

- 開始日期：2027-01-02
- 狀態：🚧 已排程：2027-01-02
- 進度：`progress.md`
- 細節：`details.md`

## 摘要

每天給 Linux 的從 `.tar.gz` 換成 Flatpak。庫自己架，用我們自己的鑰匙簽：在下載頁點一次連結，從 Discover 或 GNOME 的「軟體」裝好，之後跟著系統的其他程式一起更新。一種格式給所有的發行版用，包括 SteamOS。

## 動機

原本 Linux 上只有 `.tar.gz`（[RFC 0271](../0271-nightly-builds/README.md) 刻意先不做套件）：

- 要自己解開、自己放 `.desktop` 和圖示，應用程式選單裡才找得到。
- 更新是再下載一份，沒有東西會說有新的。
- 需要的 library 要自己裝。少了 `libavcodec` 時 MP4 播不了，也不會有人告訴你要裝什麼。有些發行版的又沒有完整的 H.264（Fedora），要另外加套件庫。
- SteamOS 的系統是唯讀的，用系統的套件管理程式裝的東西，更新時可能不見。

目標：

1. 在下載頁點一次連結就裝得起來，之後的更新和移除都和其他程式一樣，不用打指令。
2. 不管哪個發行版，不用另外裝東西就有 H.264 和 AAC，顯示卡也能解 H.264（驅動是 Mesa 的時候）。
3. 每次更新都驗得出是我們簽的。要換鑰匙時，裝過的人更新不會中斷，也不用做什麼。
4. 每天自動做、自動試裝；裝不起來的那天不發佈。

**不在範圍內**：

- **放上 Flathub**：它不收每日版（「理由和其他做法」）。有穩定版時再看。
- **`.deb`、`.rpm`、AppImage、pacman**：見「理由和其他做法」。
- **arm64**：V8 和 FFmpeg 都沒有編好的。
- **把 renderer 的 namespace 補回來**：見「sandbox」和「之後的可能」。
- **設成預設瀏覽器**：要先讓第二次啟動的 machopo 把網址交給已經開著的那個。

要解決的 `docs/limitations.md` 裡的限制：

- 「編給人下載的 machopo 不會自己更新」：用 Flatpak 裝的會，改寫那一條。
- 「發行版常把 H.264 從 Mesa 拿掉」和系統的 `libavcodec` 那幾條：補上用 Flatpak 裝的不受影響。
- 「Linux 上機器不允許沒有特權的程式開 user namespace 時……」：補上 Flatpak 裡也是這樣。

## 設計概要

**使用的人**在 https://machopo.org/download/ 點「用 Flatpak 安裝」，Discover 或「軟體」打開，按「安裝」。應用程式選單裡就有「Machopo Nightly」，之後跟著其他程式一起更新。喜歡終端機的人貼一行：

```sh
flatpak install https://machopo.org/download/machopo-nightly.flatpakref
```

**Ubuntu** 沒有預裝 Flatpak，要先 `sudo apt install flatpak`；SteamOS 和 Fedora 有。下載頁寫清楚。

**第一次下載**除了 machopo 的 71 MB，還有 Flatpak 共用的部分，約 450 MB（NVIDIA 的再多一份驅動）；電腦裡有別的程式用同一版時不用再下載。

**個人資料**在 `~/.var/app/org.machopo.Machopo.Nightly/`，移除時預設留著。之前用 `.tar.gz` 的人的在 `~/.config/machopo`，不會自動搬過去。

**要找哪一天開始壞的人**從那一天的 Release 下載 `flatpak.tar`，解開之後裝，會換掉現在裝的那一份，再一行指令換回最新的。Release 的說明寫著這兩行，都試過。Windows 的安裝程式也是這樣。

## 詳細設計

### 怎麼做出來

`scripts/dist.py package` 在 Linux 上把編好的照下面的樣子擺好，打包成 `machopo-x86_64-unknown-linux-gnu-unsigned.tar`：這一包只在 workflow 裡從編的機器交給簽的機器，不發佈。`scripts/dist.py flatpak` 解開它，用 `flatpak build-finish`、`build-export`、`build-update-repo` 做成一個庫，再打包成 `machopo-x86_64-unknown-linux-gnu-flatpak.tar`，旁邊放 `.flatpakref`。Firefox 官方的也是這樣把編好的包起來。不用 `flatpak-builder`：它是給從原始碼編的人用的。

有兩件事 Flatpak 的工具要先裝 SDK（1 GB 以上）才肯做，我們自己寫，簽章的那台機器就只要 `flatpak` 和 `gpg`：開頭四行的 `metadata`（`build-init` 的工作），和 Discover、「軟體」讀的那份目錄（`appstreamcli compose` 的工作，就是說明加上兩種大小的圖示）。

每天做一個新的庫，裡面只有那一天的，不用留著前一天的接著做（試過，更新得到）。

| | |
| --- | --- |
| 名稱 | `org.machopo.Machopo.Nightly`。以後有穩定版時兩種可以並存，和 Windows 的 `Machopo Nightly` 同一個理由（[RFC 0293](../0293-windows-installer/README.md) 的已決定的事項第 3 條） |
| runtime | `org.freedesktop.Platform` 26.08，從 Flathub 來：Chrome、Firefox、Brave、Edge 和 Zen 用的都是它（版本各自不同）。不用 GNOME 或 KDE 的：它們是在它上面多加 GTK 或 Qt，我們用不到 |
| 執行檔 | `/app/bin/machopo` |
| `.desktop`、圖示、說明（metainfo） | 檔名都是上面的名稱，Discover 和「軟體」照它們顯示 |
| 授權 | `/app/share/licenses/` |

**視窗的 app ID**：Wayland 的桌面用它找 `.desktop`，所以在 Flatpak 裡要是上面的名稱，不能是現在的 `machopo`。Flatpak 會設 `FLATPAK_ID`，`shell` 的 `window` 有它就用它；自己編的照舊是 `machopo`，才不會和裝的那一份混在一起。

**編的機器**從 `ubuntu-22.04` 換成 `ubuntu-24.04`：22.04 是為了讓 `.tar.gz` 在舊的 glibc 上也能跑，Flatpak 用的是 runtime 的，比兩個都新。

### 權限

| 權限 | 為什麼 |
| --- | --- |
| `--share=network` | 上網 |
| `--socket=wayland` | 視窗。只有 Wayland，和現在一樣 |
| `--socket=pulseaudio` | 聲音 |
| `--device=dri` | 顯示卡：畫圖和解影片 |
| `--talk-name=org.freedesktop.secrets` | 系統的鑰匙圈，放加密 cookie 的鑰匙 |

比 Chromium、Brave 和 Zen 的都少：它們要 `--device=all`（安全金鑰、搖桿）、下載或整個家目錄的資料夾，還有好幾個 D-Bus 的名稱。machopo 還沒有那些功能；以後做下載和選檔案時走 portal（系統的選檔視窗），不用開資料夾的權限。

### H.264、AAC 和顯示卡

都是 runtime 帶的，我們照舊不附解碼器：

- **`libavcodec`** 是擴充 `codecs-extra` 的，版本 62，在我們認得的 60 到 63 裡。
- **顯示卡的驅動**是擴充 `GL.default`（Mesa），其中 `-extra` 的那一份有 H.264。
- 兩個擴充都跟著 runtime 自動裝。沒有它們時 H.264 播不了，AAC、VP9 和 GPU 畫圖照常（試過）。

### 聲音

直接接 PulseAudio，和不在 Flatpak 裡時一樣。

試做時走的是 ALSA 的轉接，聽得到，但多一層。原因是 PulseAudio 的伺服器要每個程式出示一份 256 bytes 的 cookie，Flatpak 裡沒有這個檔案。PulseAudio 自己的 client 這時送 256 個零，伺服器照樣收（它認的是誰拿得到 socket）；我們用的（`cpal` 裡的 `pulseaudio`）什麼都不送，被拒絕之後退到 ALSA。所以在 Flatpak 裡放一個 256 個零的檔案，用 `PULSE_COOKIE` 指過去。不在 Flatpak 裡時沒有這個問題：桌面上別的程式早就做好那個檔案了。

### sandbox

Flatpak 不讓裡面的程式再開 user namespace，也不能 `chroot`。所以 renderer 沒有自己的 user 和 network namespace，剩 Landlock 和 seccomp。Ubuntu 預設的設定下，不在 Flatpak 裡也已經是這樣；**在 Fedora 這種允許的系統上，Flatpak 裡少一層**。

- 少掉的是第二道：renderer 連不出去，靠的還是 seccomp 不給開 socket。擋不住的是它看得到檔案在不在、多大（讀不到內容），而 Flatpak 裡看得到的本來就只有 runtime、machopo 自己和它的個人資料，看不到使用者的其他檔案。
- Firefox 的 Flatpak 也是少這一層。Chromium 的用 zypak，改請 Flatpak 開一個更小的沙盒來補（「之後的可能」）。
- 印在終端機的那句本來教人改 Ubuntu 的設定，在 Flatpak 裡沒有用，換成說是 Flatpak 不讓。

### 別的程式開的連結

`mailto:` 這類連結照舊先問再開。runtime 有 `xdg-open`（請桌面的 portal 開），沒有 `xdg-mime`，也看不到裝了哪些程式，所以問的時候寫的是 scheme（「用 mailto 開啟」），不是程式的名稱；沒有程式認得的也會問，按了之後由桌面說沒有。Chromium 在 Flatpak 裡也不知道名稱，寫的是 `xdg-open`，不過它會先問 portal 有沒有程式認得（`OpenURI.SchemeSupported`），沒有就不問使用者。我們先不做這一步，記成已知的限制。

### 簽章

- **一把 RSA 4096 的 OpenPGP 鑰匙**，名字是 `Machopo Nightly`，沒有個人的名字和 email，不設到期日。公鑰寫在 `.flatpakref` 裡。
- **由使用者自己產生**：照 `details.md` 的「產生鑰匙」，在自己的電腦上做。私鑰存進 `machopo/nightly-builds` 新的 `linux-signing` environment，AI 助手不碰。
- **只用這一把**：`dist.py` 記得它的指紋（`A3EE C078 A07F 1578 770A  A9AC EB92 E081 471B 71ED`），secret 裡的不是它就不做，那天不發佈。不然裝過的人都會更新失敗。
- **離線留一份備份**，不放上任何網站。存進 GitHub 的私鑰讀不回來：沒有備份又弄丟時，就送不出新的公鑰，裝過的人要重新安裝。
- **另外開 environment**，不用 macOS 的 `signing`：macOS 在編 machopo 的那台機器上簽，那個 job 不該連 Linux 的鑰匙都拿得到。
- **簽的東西**：那一天的 commit 和庫的索引（`summary`）。每個檔案的名字就是它的雜湊，所以簽這兩樣就夠。
- **`.flatpakref` 放在 machopo.org**，庫在 `nightly-builds`。兩邊是不同的 repo，只有一邊被改掉時，沒辦法把公鑰和程式一起換掉。

**換鑰匙**（外洩，或只是想換）：Flatpak 的索引可以帶新的公鑰，使用者更新時自動收下。步驟都在本機試過（`details.md` 的「庫的試做」）：

1. 產生新的鑰匙，`dist.py` 裡的指紋跟著改，把它的公鑰放進索引，新舊兩把一起簽。更新過一次的人就有新的公鑰，`.flatpakref` 也換成新的。
2. 隔一陣子，只用新的簽。這段期間一次都沒有更新的人會停在舊的版本，要重新安裝，所以一般的換鑰匙可以隔久一點；外洩的話要縮短。
3. 外洩的話還要公告怎麼把舊的那把從自己的電腦拿掉：不做的話，拿到它的人簽的東西，他的電腦照樣會收。預先準備第二把也一樣要做這一步。

### 庫放在哪裡

全部放在 `nightly-builds` 的 GitHub Pages，網域是我們自己的 `pkg.machopo.org`（machopo.org 的 DNS 在 Cloudflare，加一筆指過去）。庫在它底下的 `/flatpak/`。使用者的設定裡寫的是這個網址，所以以後要搬家，他們不用動。

- **整個網站一次換掉**，索引和檔案不會有新舊混在一起的時候。
- **留最近 3 天的檔案**：有人讀完索引、還沒下載完就換了一天，他要的那一個才還在。每天的庫另外打包放進那一天的 Release，做網站時由 `dist.py flatpak-site` 把最近三天的合在一起，索引用最新的那一份；不用從現在的網站把舊的抓回來。這三天裡的每一天，裝過的人也都退得回去（`flatpak update --commit=`）。三天大約 210 MB，一個網站最多 1 GB。
- **流量**：Pages 建議每月不超過 100 GB，每次更新 71 MB，大約是 47 個人每天更新。2026 年底 Linux 的 `.tar.gz` 一天下載 1 到 6 次，離得很遠。快到的時候把 `.filez`（檔案的內容，流量幾乎都在這裡）改放到 Release，在 Cloudflare 加一條轉址，Release 沒有流量上限；網址不變，使用者不會發現。這個做法已經在本機試過（`details.md` 的「庫的試做」）。

不做差異檔（static delta）：試過，執行檔太大，Flatpak 不幫它做，每次更新照樣是整個 71 MB。

### 發佈

`nightly-release.yml` 現在的 `prepare` → `build` → `publish` 中間和後面各多一些：

```
prepare ── build（三個平台）── sign Flatpak ── try Flatpak ── publish ── Pages
```

三個平台是同一個 job 的三份，後面的 job 只能等它們全部做完。試一次大約一分鐘，所以沒有拆開。

- **sign Flatpak**：只有它拿得到鑰匙。下載編的那一台打包的，做成庫，簽好。不編譯、不執行 machopo：編 machopo 會跑幾百個依賴的 build script，鑰匙不能和它們在同一台機器上。
- **try Flatpak**：沒有鑰匙，照使用者的樣子裝（下面的「測試」）。
- **publish**：除了現在的，多放打包好的庫。`.flatpakref` 不放：它在 machopo.org。
- **Pages**：Release 發佈之後，把最近三天的庫合起來，換掉網站。這一步失敗時，大家停在前一天的，不會壞掉。
- **上線的順序**：`nightly-builds` 的 `nightly.yml` 呼叫 `main` 的這一份，兩邊對不上時整個 workflow 一開始就失敗，那天三個平台都沒有新版。所以分三步，避開每天開始的 01:23 UTC 前後：
  1. `nightly.yml` 先多給 `pages: write` 和 `id-token: write`：這一份的 `pages` 要，呼叫的那一方沒有給就不能跑；先給沒有影響。
  2. 這個 branch merge 進 `main`。
  3. `nightly.yml` 再多傳 `FLATPAK_KEY`：傳一個這一份還沒有宣告的 secret 也會失敗，所以不能和第 1 步一起。
- **網域的順序**：先在 `nightly-builds` 的 Pages 設好 `pkg.machopo.org`，再在 Cloudflare 加 DNS。反過來的話，中間那段時間別人可以在自己的 repo 佔走這個網域（GitHub 的文件這樣說）。

在主 repo 手動跑的沒有鑰匙，用當場產生的鑰匙簽，走一樣的路但不發佈。

### 測試

- **`dist.py try-flatpak`**，在 CI 上跑。用本機的伺服器當 Pages。第 1、2 步用要發佈的那一份，之後的幾天用當場做的鑰匙簽，因為這裡沒有真的那把。家目錄、D-Bus 和鑰匙圈都是暫時的，不碰跑它的人的。照順序：
  1. 從 `.flatpakref` 安裝，Discover 和「軟體」讀的名稱、說明和圖示都在，跑現有的 `smoke`（JS、WebAssembly、影音、畫面、GPU process）。H.264 和 AAC 一定要有。
  2. cookie 和 localStorage 在關掉再開之後還在（用一個暫時的鑰匙圈）。
  3. 換成「隔天」的一版，開著時更新，照樣開得了新的分頁。
  4. 照「換鑰匙」的步驟換一把，更新還是得到；用不認識的鑰匙簽的、簽完之後改過一個 byte 的，都要停在原來的版本。
  5. 移除。
- **`scripts/dist_test.py`**：少了檔案就停、三天的庫合起來時索引是最新的那一份而且舊的檔案還在、Flatpak 裡的檔案就是編出來的那些、權限就是上面那幾個。
- **`shell` 的測試**：有 `FLATPAK_ID` 時視窗的 app ID 是它。
- **只能手動確認**：Discover 和「軟體」裡的樣子、應用程式選單的圖示、聲音、SteamOS 的桌面模式和遊戲模式、NVIDIA。

發行版不用一個一個試：裡面的 library 都是 runtime 的，到哪裡都一樣。

### 分階段

1. **裝得起來**：`dist.py flatpak` 和 `try-flatpak`、app ID、聲音直接接 PulseAudio、那句教人改設定的話，用當場產生的鑰匙簽，本機和 CI 上都試。這一段不需要真的鑰匙。
2. **每天發佈**：workflow 和合併三天的庫；使用者產生鑰匙；Pages 的網域，使用者在 Cloudflare 加一筆 DNS；下載頁（`machopo.org` 的 repo，只有英文）。第一次真的發佈之後，照下載頁在 Fedora 和 Ubuntu 上各裝一次，隔天再更新一次。
3. **實機**：SteamOS 和 NVIDIA，照「待決定」的第 1 題。

## 缺點

- **Discover 裡搜不到**，要先從我們的網站點過。這是不上 Flathub 的代價。
- **在允許 user namespace 的系統上，renderer 少一層 sandbox**（「sandbox」）。
- **多一把鑰匙要保管**。外洩的話，別人就能做出使用者的電腦會收的更新。不過裝的時候沒有用 root 跑的 script，裝好的也關在 Flatpak 的沙盒裡，這一點比 `.deb` 和 `.rpm` 好。
- **runtime 要跟著升級**：每一版支援兩年，之後使用者會看到過期的警告。升級時 `libavcodec` 可能換版本，要先確認認得。
- **第一次下載大**，而且每次更新都是整個執行檔。
- **人多了要再搬一次**：Pages 的流量有建議的上限（「庫放在哪裡」）。
- 多靠一個服務：Flathub（runtime 從那裡來）。它壞掉時裝不了新的，已經裝好的不受影響。

## 理由和其他做法

一種格式就夠所有的發行版用，是選 Flatpak 的主要理由。

| | 為什麼不選 |
| --- | --- |
| **只發 `.tar.gz`**（Servo） | 「動機」裡的四件事照舊 |
| **`.deb` 和 `.rpm` 加套件庫**（Chrome、Edge、Firefox、Brave、Ladybird、Helium） | 2027-01-02 先選了這個，試做也成功，同一天改掉。要顧兩種格式和每個發行版的 library 清單，舊的 Ubuntu 和 Debian 沒有夠新的 `libavcodec`，SteamOS 裝不了。當時不選 Flatpak 是因為 sandbox 少一層，實際試了之後，和 Ubuntu 預設的情況一樣 |
| **兩種都做**（Firefox、Brave、Ladybird） | 最齊全，但是維護的東西最多 |
| **放上 Flathub**（Firefox、Brave、Zen） | 它不收每日版，要從原始碼編（編的時候不能上網），打包的設定檔不能有 AI 寫的內容，程式裡有的要申報，審核的人可以因此拒絕 |
| **AppImage**（Zen、Ladybird、Helium 也有） | 好處和 `.tar.gz` 差不多：不用安裝，但是選單、需要的 library 和更新一樣沒有解決 |
| **不簽** | 使用者要自己關掉檢查。沒有一家瀏覽器這樣做 |

完整的比較在 `details.md`。

## 先例

| | Flatpak | 其他 |
| --- | --- | --- |
| Zen | Flathub | AppImage、`.tar.xz`，沒有 `.deb` 和 `.rpm`：最接近我們選的 |
| Firefox | Flathub，官方的 | APT、DNF、`.tar.xz` |
| Chromium（Google Chrome） | Flathub，不是官方的；Chromium 的用 zypak 補 sandbox | APT、DNF |
| Brave | Flathub，官方的 | APT、DNF |
| WebKit（GNOME Web） | 每日版是 GNOME 自己的 Flatpak 庫 | 發行版自己的 |
| Ladybird | 自己的庫 | APT、DNF、pacman、AppImage |
| Helium | 不做 | APT、DNF、AppImage |

每日版放在自己的庫，照 GNOME Web 和 Ladybird；公鑰和程式分開放照 Ladybird，每種格式一把鑰匙也是；簽在 GitHub Actions 照 Helium 和 GitHub 的 `gh` 的套件。

## 已決定的事項

1. **做 Flatpak，庫自己架**（2027-01-02）。當時 `.tar.gz` 照舊，同一天由第 4 條改掉。一種格式所有的發行版都能用，包括 SteamOS。不選 `.deb` 和 `.rpm`（同一天先選了它們，實際試過 Flatpak 之後改掉）、兩種都做、只發 `.tar.gz`，理由在「理由和其他做法」。代價是 Discover 裡搜不到、Ubuntu 要先裝 Flatpak，還有要保管簽章的鑰匙。
2. **用自己的一把鑰匙，在 GitHub Actions 上由一個只負責簽的 job 自動簽，離線留一份備份；公鑰放在 machopo.org、和程式分開**（2027-01-02）。不選簽章服務：太重。不選手動簽：每天都要有人簽。原本還要第二把離線備用，因為 `apt` 和 `dnf` 換鑰匙時使用者要自己下指令（Firefox 2026-08 就是）；改成 Flatpak 之後新的公鑰會自動送到，同一天改成一把。代價是 GitHub 的帳號被盜時鑰匙可能外洩，那時才產生新的。
3. **庫全部放在 GitHub Pages，網址是自己的 `pkg.machopo.org`**（2027-01-02）。免費、最簡單，Flatpak 的說明文件就教這樣做，GitHub 的 `gh` 的套件庫也是。不選一開始就把大檔案分到 Release：沒有找到 Flatpak 的庫這樣做，現在的下載量也用不到。不選租空間：要付費，多一組鑰匙。不選 container registry：索引和簽章的方式不同，沒有試過。代價是人多了要改；因為網址是自己的，改的時候使用者不用動。

4. **不再給 `.tar.gz`**（2027-01-02，改掉第 1 條的「照舊」）。只剩一種格式要做、試和說明，和 Windows 同一天拿掉 zip 一樣；GNOME Web 的每日版也只有 Flatpak。不選留在 Release 裡、下載頁不寫：每天照樣要做、要試。不選兩種都給（Firefox、Zen）：下載頁要解釋兩次，那一天的 `.tar.gz` 只有 3 次下載。代價有四個：沒有 Flatpak 的電腦要自己編；Fedora 這類系統上 renderer 的隔離少一層；看不到家目錄的檔案；裝舊的一天會換掉現在的那一份。在第一次真的發佈、確認裝得起來之後才 merge，不然那次失敗時 Linux 沒有東西可以下載。

## 待決定

1. **系統沒有鑰匙圈可用時，cookie 怎麼辦**。現在只留在記憶體，關掉就登出；Chromium 改用沒有保護的方式存，Firefox 本來就不加密。SteamOS 的遊戲模式有沒有鑰匙圈還不知道：第 3 段在實機上試，有的話這一題就不用決定。

## 之後的可能

- **請 Flatpak 幫 renderer 開更小的沙盒**，把少掉的那一層補回來，像 Chromium 的 zypak。
- **有穩定版之後放上 Flathub**，Discover 裡就搜得到。
- **提示「重新啟動就是新的一版」**：三個平台可以一起做。
- arm64。

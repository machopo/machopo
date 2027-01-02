# RFC 0294 的細節：Linux 的 Flatpak

都是 2027-01-02 查的和試的。

## 各家給 Linux 什麼

| | 套件庫 | Flatpak | 其他 |
| --- | --- | --- | --- |
| Chrome、Edge | APT、DNF | Flathub，不是官方的 | |
| Firefox（每日版也有 APT、DNF） | APT、DNF | Flathub，官方的 | `.tar.xz` |
| Brave | APT、DNF | Flathub，官方的 | |
| Ladybird | APT、DNF、pacman | 自己的庫 | AppImage |
| Helium | APT 自己做，DNF 用 Fedora 的 COPR | 不做 | AppImage |
| Zen | | Flathub，官方的 | AppImage、`.tar.xz` |
| Servo | | | 只有 `.tar.gz` |

Flathub 上到目前為止的安裝次數：Firefox 1298 萬、Chrome 1277 萬、Brave 721 萬、Chromium 225 萬、Zen 158 萬。

**Flathub 的規定**（和我們有關的）：

- 每日版、開發中的版本、要天天更新的，正式的和測試的庫都不收。
- 看得到原始碼的程式一定要從原始碼編，編的時候不能上網。
- 打包的設定檔（manifest）不能有 AI 寫的或幫忙寫的內容。程式裡有 AI 寫的要申報是哪些、多少，審核的人可以因此拒絕。送審和回覆也不能由 AI 做。

**SteamOS**：Valve 的說明請人從 Discover 裝 Flatpak，因為它裝在可以寫的那一區，系統更新不會弄壞；用 `pacman` 裝的，下次更新可能不見。

**Ubuntu** 24.04 的 `ubuntu-desktop` 和 `ubuntu-desktop-minimal` 都沒有帶 Flatpak，套件庫裡有。

## Flatpak 的試做

把 `nightly-builds` 2027-01-01 那一版的 `.tar.gz` 包成 Flatpak（runtime 是 `org.freedesktop.Platform`，先用 25.08 試了全部，再用 26.08 重跑 `dist.py smoke` 和影片的比對，結果一樣），在 Fedora 45、Radeon 890M 上跑。權限是 README 那張表的。

| | 結果 |
| --- | --- |
| `dist.py smoke` | 過；H.264 和 AAC 都有 |
| GPU | 網頁的 tile 和 WebGL 都是顯示卡畫的（RADV） |
| 顯示卡解影片 | H.264 和 VP9。八個位置的畫面和 CPU 解的一模一樣 |
| 關掉顯示卡解碼 | H.264 和 VP9 都由 CPU 解，照樣播 |
| 聲音 | 開視窗播有 AAC 的影片，系統收到聲音，是經過「ALSA plug-in」來的；第 1 段改成直接接 |
| 視窗 | 開得起來，縮放比例 1.33 正確 |
| cookie | 有鑰匙圈時關掉再開還在；沒有給鑰匙圈的權限時，只留在記憶體 |
| localStorage | 都還在 |
| 開著時更新 | 更新之後再開三個分頁，都開得起來 |
| renderer 的 sandbox | 沒有自己的 namespace，印出現有的那句提醒；Landlock 和 seccomp 照舊 |
| 拿掉兩個 `-extra` 的擴充 | H.264 沒有了，AAC、VP9、WebGL 照常 |

- **在這台上 Flatpak 的 H.264 比直接跑的好**：Fedora 的 `libavcodec` 只有 OpenH264，直接跑時 H.264 由 CPU 解，同一段影片一跳轉就是 `PIPELINE_ERROR_DECODE`（已知的限制）。
- **下載的大小**：全新的資料夾裝 26.08 的 runtime 和跟著來的擴充（兩份 `GL.default`、`codecs-extra` 等），量到 450 MB，裝好 1.3 GB；加上 machopo 71 MB。
- **Flatpak 擋的 system call**（它的 `flatpak-run.c`）：`unshare`、`setns`、`mount`、`chroot`、帶 `CLONE_NEWUSER` 的 `clone` 都是 `EPERM`，`clone3` 是 `ENOSYS`。Landlock 沒有擋。

還沒有試過：SteamOS、Intel、NVIDIA、Ubuntu、Discover 和「軟體」裡的樣子、真正的 GitHub 和 Cloudflare。

### 各家開的權限

| | 裝置 | 資料夾 | D-Bus 的名稱 |
| --- | --- | --- | --- |
| machopo | `dri` | 無 | 1 個 |
| Chromium | `all` | 整個家目錄 | 12 個 |
| Brave | `all` | 下載、桌面、`/etc`、`/tmp` 等 | 18 個 |
| Zen | `all` | 下載等 | 7 個 |

## 庫的試做

做了六天份，用兩把試用的鑰匙簽，放在本機的伺服器上：小檔案從一個網址給，`.filez` 轉址到另一個路徑，檔名攤平成 `objects.<兩個字>.<其餘>.filez`，模仿小檔案在 Pages、大檔案在 Release 的樣子（下面的 A；選的 C 少了轉址，更單純）。從 `.flatpakref` 安裝，兩把公鑰都寫在裡面。

| | 結果 |
| --- | --- |
| 安裝 | 過，24 個檔案，70.8 MB（runtime 另外從 Flathub 來） |
| 隔天更新（換成另一天編的執行檔） | 過，12 個檔案，74.4 MB |
| 換第二把鑰匙簽，也做了差異檔 | 照樣更新；執行檔還是整個下載，70.8 MB |
| 用不認識的鑰匙簽 | 停在前一天的。`flatpak` 只說找不到，當成警告，結束碼是 0 |
| `.filez` 改過一個 byte | 停在前一天的，`Corrupted file object` |
| 重新做的庫，沒有前一天的紀錄 | 照樣更新；執行檔沒有變，所以幾乎不用下載 |

**換鑰匙**（另外試的，`.flatpakref` 裡只有舊的公鑰）：

| | 結果 |
| --- | --- |
| 沒有先說，直接用新的簽 | 停在前一天的 |
| 索引先帶新的公鑰（舊的簽），使用者更新一次，之後只用新的簽 | 照樣更新 |
| 很久沒更新，回來時是新舊一起簽的，之後只用新的簽 | 照樣更新 |

一天的庫：小檔案 38 個、共 10 KB，`.filez` 10 個。

## 庫放在哪裡

| | 好處 | 壞處 | 誰這樣做 |
| --- | --- | --- | --- |
| **A. 小檔案放 GitHub Pages，大檔案放 Release，前面是自己的網址** | 免費，Release 沒有流量上限；不用多一組鑰匙；以後搬家，使用者不用改 | 檔案分在兩個地方；要在 Cloudflare 多設一條轉址 | 沒有找到 Flatpak 的庫這樣做。Trivy 的套件庫用自己的網址，經過 Cloudflare 轉到 GitHub Pages |
| **B. 租空間（S3、R2），用自己的網域** | 全部在同一個地方，最單純 | 要付費、多一組鑰匙，每天上傳的程式自己寫 | 沒有查到 Ladybird 和 GNOME 的放在哪裡，都是自己的網址。Brave 的套件庫用 S3 |
| **C. 全部放在 GitHub Pages**（選這個） | 免費，網址可以是自己的，Flatpak 的說明文件就教這樣做 | 一個網站最多 1 GB，一個月的流量建議不超過 100 GB。每天更新的人一個月下載約 2.1 GB，四十幾個人就滿了 | 小的程式；GitHub 的 `gh` 的套件庫 |
| **D. GitHub 的 container registry（OCI）** | 免費，檔案在同一個地方 | Flatpak 的 OCI 要另外做一份它自己格式的索引；簽章的方式也不同。沒有試過 | Fedora 的 Flatpak（自己的 registry） |

對使用者來說，A、B、C 看起來一樣：都是我們自己的網址。

GitHub 的 Release 一個最多 1000 個檔案，一個檔案最多 2 GiB，總大小和流量沒有上限。之後改成 A 時，一天多不到 10 個，離上限很遠。

## 更新時還開著

開著 2027-01-01 那一版的 `machopo`，照套件管理程式的做法換掉檔案（新檔案改名蓋過去），再開一個分頁。換成同一版、換成別的一版，結果都一樣：

```
before: up
exe is now: …/machopo (deleted)
after: Target.createTarget: Failed to open a new tab
WARN couldn't open a tab: failed to start renderer: No such file or directory (os error 2)
```

Chromium 在 `content/browser/child_process_host_impl.cc` 從 `/proc/self/exe` 開子 process，註解是「so updates can't swap out the binary from underneath us」。

## `.deb` 和 `.rpm` 的試做

改成 Flatpak 之前試的。用同一版的 `.tar.gz` 做成 `.deb`（47.5 MB）和 `.rpm`（51.5 MB），再做三天份的 APT 和 DNF 套件庫，在四個乾淨的容器裡裝：

| | 安裝、更新、換第二把鑰匙簽 | `dist.py smoke` | H.264、AAC |
| --- | --- | --- | --- |
| Ubuntu 22.04 | 過 | 過 | 沒有（`libavcodec` 太舊） |
| Ubuntu 24.04 | 過 | 過 | 有 |
| Debian 12 | 過 | 過 | 沒有（`libavcodec` 太舊） |
| Fedora 45 | 過 | 過 | 有 |

- 可行，但是每個發行版的 library 名稱和版本都要顧，H.264 也照各家的。
- **換鑰匙要靠先給出去的公鑰**：只給第一把的公鑰，換第二把簽之後，Ubuntu 24.04 和 Fedora 45 都拒絕新的索引，停在前一天的版本。
- **AppArmor 的設定檔**可以讓 `.deb` 版在 Ubuntu 上把 namespace 拿回來（Ubuntu 自己帶了 Chrome、Firefox、Brave 和 Edge 的）；容器裡載入不了，沒有試到。這是 `.deb` 比 Flatpak 好的地方。

## 鑰匙

- **各家的樣子**：Ladybird 每種格式一把 ed25519，沒有到期日，公鑰放在網站的 repo，不和程式放在一起；Flatpak 的也有自己的一把。Brave 的公鑰檔裡有三把 RSA 4096，各十年。Chrome 一把主鑰匙，簽章的子鑰匙三年，大約每年換一把新的。Firefox 的 DNF 是 2015 年的主鑰匙加兩年的子鑰匙。
- **Firefox 的外洩**：2026-08-10 公告換掉簽章的子鑰匙，因為沒有加密的一份被 commit 到私有的 GitHub repo。Fedora 42 以前和 RHEL 的使用者要自己刪掉舊的鑰匙才能繼續更新，Fedora 43 起只要確認一次。
- **選 RSA 4096**：試過。ed25519 比較短，但沒有別的好處。
- **不設到期日**：到期之後，沒有跟著換的人更新會停掉，而我們換鑰匙靠的是索引帶新的公鑰，不靠到期。代價是外洩的那把不會自己失效。
- **產生的步驟**在下一節。
- **私鑰不另外加密碼**：密碼也要放在同一個 environment 裡，拿得到一個就拿得到另一個。離線的備份由使用者自己加密收著。

### 產生鑰匙

由使用者在自己的 Linux 電腦上做，一次，六步都在同一個終端機視窗。鑰匙放在記憶體裡的暫時資料夾，不進平常用的 `~/.gnupg`，做完就沒有了。下面的指令 2027-01-02 用一把丟掉的鑰匙試過（第 4 步沒有）。

1. 產生鑰匙：

   ```sh
   export GNUPGHOME=$(mktemp -d -p "$XDG_RUNTIME_DIR")
   gpg --batch --passphrase '' --quick-generate-key 'Machopo Nightly' rsa4096 sign never
   ```

2. 做離線的備份。會請你設一個密碼，密碼和檔案分開收。檔案放進隨身碟或密碼管理程式，不放上任何網站：

   ```sh
   gpg --armor --export-secret-keys | gpg --no-symkey-cache --symmetric --output ~/machopo-nightly-key.gpg
   ```

3. 確認備份讀得回來。它會再問一次密碼（沒有 `--no-symkey-cache` 就不問，密碼記錯了也不會發現），最後一行要是 `secret keys imported: 1`：

   ```sh
   mkdir -m 700 "$GNUPGHOME/check"
   gpg --no-symkey-cache --decrypt ~/machopo-nightly-key.gpg | GNUPGHOME="$GNUPGHOME/check" gpg --import
   ```

4. 放進 `nightly-builds` 的 `linux-signing` environment，只准 `main` 用，和 macOS 的 `signing` 一樣：

   ```sh
   gh api --method PUT repos/machopo/nightly-builds/environments/linux-signing \
     -F 'deployment_branch_policy[protected_branches]=false' -F 'deployment_branch_policy[custom_branch_policies]=true'
   gh api --method POST repos/machopo/nightly-builds/environments/linux-signing/deployment-branch-policies -f name=main
   gpg --armor --export-secret-keys | gh secret set FLATPAK_KEY --repo machopo/nightly-builds --env linux-signing
   ```

5. 匯出公鑰。這一份可以給任何人看，之後 commit 進 repo：

   ```sh
   gpg --armor --export > ~/machopo-nightly-public.asc
   ```

6. 把隨身碟的備份收好之後，清掉電腦上的：

   ```sh
   gpgconf --kill all; rm -r "$GNUPGHOME"; unset GNUPGHOME; rm ~/machopo-nightly-key.gpg
   ```

## 參考資料

- [Flathub 的規定](https://docs.flathub.org/docs/for-app-authors/requirements)
- [Valve 的 Steam Deck 桌面說明](https://help.steampowered.com/faqs/view/671A-4453-E8D2-323C)
- [Flatpak：架一個庫](https://docs.flatpak.org/en/latest/hosting-a-repository.html)、[runtime 支援多久](https://docs.flatpak.org/en/latest/available-runtimes.html)
- 各家的設定檔：[Chromium](https://github.com/flathub/org.chromium.Chromium)、[Brave](https://github.com/flathub/com.brave.Browser)、[Zen](https://github.com/flathub/app.zen_browser.zen)；[zypak](https://github.com/refi64/zypak)
- [Firefox 的 Flatpak 少一層 sandbox](https://bugzilla.mozilla.org/show_bug.cgi?id=1756236)
- [Firefox 怎麼包 Flatpak](https://github.com/mozilla-firefox/firefox/blob/main/python/mozbuild/mozbuild/repackaging/flatpak.py)
- [freedesktop-sdk 25.08：`codecs-extra`](https://discourse.flathub.org/t/freedesktop-sdk-25-08-0-released/10399)
- [Ladybird 的公鑰設定](https://github.com/LadybirdBrowser/ladybird.org/blob/HEAD/src/lib/downloads/config.ts)
- [Mozilla 換簽章鑰匙的公告](https://blog.mozilla.org/security/2026/08/10/updated-gpg-key-for-signing-firefox-and-thunderbird-releases/)
- [Trivy 的 DNF 索引](https://github.com/aquasecurity/trivy/blob/main/ci/deploy-rpm.sh)
- Chromium：[`child_process_host_impl.cc`](https://chromium.googlesource.com/chromium/src/+/refs/heads/main/content/browser/child_process_host_impl.cc)
- [GitHub Pages 的限制](https://docs.github.com/en/pages/getting-started-with-github-pages/github-pages-limits)、[Release 的限制](https://docs.github.com/en/repositories/releasing-projects-on-github/about-releases)
- [Cloudflare 的轉址](https://developers.cloudflare.com/rules/url-forwarding/)
- [GitHub Pages 的自訂網域](https://docs.github.com/en/pages/configuring-a-custom-domain-for-your-github-pages-site/managing-a-custom-domain-for-your-github-pages-site)

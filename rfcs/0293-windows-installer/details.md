# RFC 0293 的細節：Windows 的安裝程式

都是 2027-01-02 查的，從各專案的原始碼和最新的發行檔看，不是看介紹。

## 各家用什麼

| | Windows 上用什麼 | 也給 zip |
| --- | --- | --- |
| Chromium | 自己的 `mini_installer.exe`，預設裝給目前的使用者，`--system-level` 才裝整台電腦 | 每個 revision 一份 |
| Firefox | NSIS；另外有 MSI（包著同一個）和給公司的 MSIX | 有 |
| Servo | WiX 7：MSI 再包成一個 exe，裝在 Program Files | 有 |
| Ladybird | 沒有安裝程式 | 只有 zip |
| Zen | Firefox 的 NSIS，改幾個地方 | 沒有 |
| Floorp | 應該也是 Firefox 的【推論，沒有找到自己的腳本】；另外用 Tauri 寫了一個線上安裝的小程式 | 沒有 |
| LibreWolf | 自己的 NSIS 腳本，要系統管理員的權限；另外有 MSIX | 有 |
| Tor、Mullvad | 自己的 NSIS 腳本 | 沒有查 |
| qutebrowser | 自己的 NSIS 腳本 | 有 |
| ungoogled-chromium | Chromium 的 `mini_installer.exe` | 有 |
| Helium | Chromium 的，外面包一層 NSIS 的畫面，讓人選裝給誰 | 有 |
| Min | Squirrel | 有 |
| Zed | Inno Setup，只裝給目前的使用者 | 沒有查 |
| VS Code | Inno Setup，使用者版和整台電腦版各一個 | 沒有查 |

Tauri 的打包程式預設兩種都做：NSIS 的 `.exe`（預設只裝給目前的使用者）和 WiX 3.14 的 `.msi`。cargo-packager 是同一類的獨立工具，不是 Tauri 的程式也能用，最近一次發新版是 2025-11-27。

沒有瀏覽器用 Inno Setup。多數是改自 Firefox 或 Chromium，安裝程式跟著沿用，不是比較過才選的。

## 三個工具

| | Inno Setup 7.1.1 | NSIS | WiX 7 |
| --- | --- | --- | --- |
| 做出來的 | `.exe` | `.exe` | `.msi`，可以再包成 `.exe` |
| 怎麼寫 | 一節一節列出檔案、捷徑、語言；特別的才寫 Pascal | 每一步都寫成指令 | XML |
| 蓋過舊版、移除 | 內建，靠 `AppId` 認出同一個程式 | 自己寫 | 內建（`MajorUpgrade`） |
| 關掉開著的程式 | 安裝時內建（`CloseApplications`）；移除時沒有 | 自己寫或用外掛 | 由 Windows Installer 處理 |
| 繁中、簡中、日文、韓文 | 7.1.1 都是官方的；6.7.1 的中文是非官方的 | 都有 | 沒有查 |
| `windows-2025` 的 runner | 內建 6.7.1 | 沒有 | 內建 3.14.1 |
| 授權 | 免費，准許商業使用；請商業使用者買一份，不是必須 | 免費 | 年收入一萬美元以上的使用者要付維護費 |

Inno Setup 的授權要保留它的版權聲明，已經在它產生的程式的「關於」裡，不用另外附。

## `AppMutex` 和檢查檔案

Inno Setup 的 `AppMutex` 在安裝和移除開始時看某個具名的 mutex 在不在，要程式自己建。machopo 沒有，要加的話是 `viz_platform` 裡的一處 `unsafe`。改成看 `machopo.exe` 能不能用可以寫入的方式打開：Windows 不准寫入正在執行的映像，所以打不開就是還有 process 在用它，renderer 和 GPU process 也算，不用改 machopo。

VS Code 用 `CloseApplications=force`，註解說明是因為更新時關不掉的情形變多，而它的更新程式已經先確定可以關。Zed 也用 `force`。我們不用：強制關掉時正在填的表單會不見，而且實測靠不住（`README.md` 的「machopo 還開著的時候」）。

## 自動更新時的做法（留給之後參考）

- **Zed**：背景用 `/verysilent /update=true` 把新版裝進旁邊的資料夾，結束時由另一個小程式換過去。
- **VS Code**：背景下載、比對 SHA-256，用 `/verysilent` 跑安裝程式，準備好了再通知使用者重新啟動。
- **Tauri**：更新檔一定要有它自己的簽章（minisign），驗過才裝，和 Windows 的簽章無關。
- machopo 開新的 GPU process 時用 `current_exe()` 找自己。開著時換掉執行檔的話，新的 process 會是新的一版，和舊的 Browser 說的訊息可能對不上；所以要嘛等全部關掉才換，要嘛每一版一個資料夾。

## 參考資料

- Inno Setup：[下載](https://jrsoftware.org/isdl.php)、[原始碼和說明](https://github.com/jrsoftware/issrc)
- [runner 的軟體清單](https://github.com/actions/runner-images/blob/main/images/windows/Windows2025-Readme.md)、[WiX 的維護費](https://docs.firegiant.com/wix/osmf/)
- 微軟：[Packaging overview](https://learn.microsoft.com/en-us/windows/apps/package-and-deploy/packaging/)、[What is MSIX?](https://learn.microsoft.com/en-us/windows/msix/overview)、[已知的資料夾](https://learn.microsoft.com/en-us/windows/win32/shell/knownfolderid)
- Chromium：[`mini_installer`](https://github.com/chromium/chromium/blob/main/chrome/installer/mini_installer/README.md)、[`setup`](https://github.com/chromium/chromium/blob/main/chrome/installer/setup/README.md)；Firefox：[安裝程式](https://firefox-source-docs.mozilla.org/browser/installer/windows/installer/index.html)
- Servo：[`package_commands.py`](https://github.com/servo/servo/blob/main/python/servo/package_commands.py)；Ladybird：[`build-release.yml`](https://github.com/LadybirdBrowser/ladybird/blob/master/.github/workflows/build-release.yml)
- [Zen](https://github.com/zen-browser/desktop)、[Floorp](https://github.com/Floorp-Projects/Floorp)、[LibreWolf](https://codeberg.org/librewolf/bsys6)、[Tor](https://gitlab.torproject.org/tpo/applications/tor-browser-build)、[qutebrowser](https://github.com/qutebrowser/qutebrowser/tree/main/misc/nsis)、[ungoogled-chromium](https://github.com/ungoogled-software/ungoogled-chromium-windows)、[Helium](https://github.com/imputnet/helium-windows)、[Min](https://github.com/minbrowser/min/blob/master/scripts/buildWindows.js)
- [Zed 的 `zed.iss`](https://github.com/zed-industries/zed/blob/main/crates/zed/resources/windows/zed.iss)、[VS Code 的 `code.iss`](https://github.com/microsoft/vscode/blob/main/build/win32/code.iss)、[Tauri 的打包程式](https://github.com/tauri-apps/tauri/tree/dev/crates/tauri-bundler/src/bundle/windows)、[cargo-packager](https://github.com/crabnebula-dev/cargo-packager)

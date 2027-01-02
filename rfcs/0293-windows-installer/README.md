# RFC 0293：Windows 的安裝程式

- 開始日期：2027-01-02
- 狀態：👍 已接受：2027-01-02
- 細節：`details.md`

## 摘要

每天的 Windows 下載檔多一個安裝程式 `machopo-x86_64-pc-windows-msvc-setup.exe`，用 Inno Setup 做，裡面的檔案和 zip 完全一樣。裝完有開始功能表的捷徑，在「設定」裡移除得掉，裝新的一版直接蓋過舊的。zip 照舊一起發。沒有簽章，所以第一次打開的警告和現在一樣。

## 動機

現在 Windows 上只有 zip（[RFC 0271](../0271-nightly-builds/README.md) 刻意先不做安裝程式）：

- 沒有開始功能表的捷徑，要自己記得解開在哪裡。
- 更新是再解開一份，舊的留在原處，久了有好幾份。
- 沒有「移除」，只能自己刪資料夾。
- 位置每個人都不一樣，之後要做自動更新、設成預設瀏覽器，都沒有固定的地方可以指。

目標：

1. 點兩下、按「安裝」就裝好。
2. 新的一版直接蓋過舊的，不留下舊版才有的檔案，也不動個人資料。
3. 移除之後，只留下個人資料。
4. 可以不開視窗安靜地裝，之後的自動更新用得到。
5. 每天自動做、自動試裝；裝不起來的那天不發佈。

**不在範圍內**：

- **macOS 和 Linux**：macOS 已經有 `.dmg`；Linux 的 `.deb`、Flatpak 另外談。
- **簽章**：照 RFC 0271 的決定先放著。這份只留好位置，之後加上去不用重做。
- **自動更新、提示有新版**：這份只確保之後接得上（「之後的可能」）。
- **設成預設瀏覽器、開檔案的關聯**：要先讓第二次啟動的 machopo 把網址交給已經開著的那個，現在是直接結束。
- **MSI 和 MSIX**：見「理由和其他做法」。

要解決的 `docs/limitations.md` 裡的限制：無。

## 設計概要

**使用的人**從 https://machopo.org/download/ 下載 `setup.exe`。Windows 先警告一次（沒有簽章），選「仍要執行」，按「安裝」，就能從開始功能表打開。之後要更新，下載新的再裝一次。不想安裝的，同一頁還有 zip。

**要找哪一天開始壞的人**照舊用 zip：每一天解開在自己的資料夾，不會互相蓋掉。

**開發 machopo 的人**在 Windows 上跑：

```sh
python3 scripts/dist.py package
python3 scripts/dist.py installer target/dist/machopo-x86_64-pc-windows-msvc.zip
```

## 詳細設計

### 安裝程式怎麼做出來

設定檔是 `resources/windows/` 底下新的 `installer.iss`。`scripts/dist.py` 多一個 `installer <zip>`：解開 zip，把整個資料夾交給 Inno Setup 的編譯器 `ISCC.exe`。從 zip 做而不是另外收集檔案，兩種下載檔的內容才一定相同；之後有簽章時，也是先簽好 `machopo.exe` 再做這兩個。

Inno Setup 用 7.1.1，CI 從它的 GitHub Release 下載（13.6 MB），比對 SHA-256 之後才用。不用 runner 內建的那一份：現在是 6.7.1，沒有官方的中文，而且會跟著 runner 的映像換版本。

### 裝了什麼

名稱是 `Machopo Nightly`，只裝給目前的使用者，在 `%LOCALAPPDATA%\Programs\Machopo Nightly`，不要系統管理員的權限（`PrivilegesRequired=lowest`），位置不讓人改：之後的自動更新和移除都知道它在哪裡。

| | 內容 |
| --- | --- |
| 檔案 | zip 裡的全部：`machopo.exe`、C runtime 的兩個 DLL、`README.txt`、`licenses/` |
| 捷徑 | 開始功能表一個；桌面的可以勾，預設不勾 |
| 「設定 → 應用程式」 | 名稱、日期和 commit、圖示、移除 |
| 裝完 | 可以勾「立刻打開」，預設勾 |

- **系統**：x86-64 的 Windows 11，更舊的直接說不能裝：machopo 的 sandbox 只在 Windows 11 上跑過。ARM64 的 Windows 11 會模擬 x64，准它裝。
- **語言**：繁中、簡中、日文、韓文、英文，跟著系統選，不另外問。和瀏覽器的介面是同樣五種。自己加的句子很少，和 `.iss` 放在一起，不進 `crates/l10n`：那裡的句子是編進 machopo 的。
- **版本**：`AppVersion` 是日期和 commit，例如 `2027-01-02 (05b162d3)`，和 `machopo --version` 說的同一個；Windows 要的四個數字寫成 `2027.1.2.0`。

### 蓋過舊版

- 裝之前先刪掉 `licenses/` 整個資料夾，不留下已經不用的。根目錄的檔案照名稱蓋過；以後少了某個檔案時，在 `.iss` 寫明要刪。
- 准許裝比較舊的一版。資料庫被新版升級過的話，舊版打不開，這和 zip 一樣（RFC 0271 的已決定的事項第 4 條）。

### machopo 還開著的時候

Windows 不讓人覆蓋正在執行的程式。

- **安裝**：先用 Inno Setup 內建的做法（`CloseApplications`，它用 Windows 的 Restart Manager）：列出開著的 machopo，問過之後幫忙關掉。machopo 的 renderer 和 GPU process 也是同一個執行檔、沒有視窗，Restart Manager 關不關得乾淨沒有試過，第 1 段先試。不行的話改用下面那種檢查，請使用者自己關。
- **移除**：Inno Setup 的移除程式不會去關別的程式。它先試著用可以寫入的方式打開 `machopo.exe`，打不開就是還在執行，請使用者關掉再繼續。這樣不用改 machopo。Zed 和 VS Code 用的是 `AppMutex`，程式開著時要自己建一個具名的 mutex，我們不需要為了這件事多一處 `unsafe`。
- **安靜地裝**：machopo 開著就失敗、回傳錯誤碼，不強制關掉。正在填的表單不能因為背景的更新不見；之後的自動更新等 machopo 關了才裝。

### 移除

刪掉裝進去的檔案、捷徑和「設定」裡的登記。個人資料（`%LOCALAPPDATA%\machopo\User Data`）不動，移除完用一句話說它在哪裡、不要的話可以自己刪；安靜地移除時不說。更新也不動它。

### sandbox

renderer 和 GPU process 在 AppContainer 裡。從「下載」資料夾跑沒有問題，安裝的位置一樣只有使用者自己的權限，應該也可以【推論】，第 1 段確認。

### 發佈

`nightly-release.yml` 的 Windows 那個 job 在打包之後多兩步：做安裝程式、試裝。publish 要等齊的檔案清單和 Release 的說明各多一列。下載頁（`machopo.org` 的 repo，五種語言）把安裝程式放在第一個，zip 寫成「不用安裝的版本」。

### 測試

- **`dist.py smoke <setup.exe>`**，只在 CI 的 runner 上跑，照順序：
  1. 安靜地裝，看檔案和 zip 一樣、有捷徑、登記了移除。
  2. 跑現有的 `smoke`（JS、WebAssembly、影音、畫面、GPU process）。
  3. machopo 開著時再裝一次，要失敗，而且開著的那個沒有受影響。
  4. 關掉再裝一次，預先放進去的舊的授權檔要不見。
  5. 安靜地移除，資料夾、捷徑和登記都不見，個人資料還在。

  電腦上已經裝了 machopo 就不跑：識別碼相同，會蓋掉使用者自己的那份。
- **`scripts/dist_test.py`**：找不到 `ISCC.exe`、版本數字怎麼換、zip 少了檔案，用假的編譯器。
- **只能手動確認**：警告的樣子、五種語言的畫面、從開始功能表打開、開著時安裝的對話框。

### 分階段

1. **在開發機上裝得起來**：`.iss`、`dist.py installer` 和 `smoke`。先試兩件事：安裝的位置裡 sandbox 跑不跑得起來、Restart Manager 關不關得掉。要在這台電腦上下載並安裝 Inno Setup，到時候先問。
2. **每天發佈**：workflow、Release 的說明、下載頁。第一次真的發佈之後，從下載頁下載裝一次。

## 缺點

- 每天多一個檔案要做、要試，Windows 的 job 久一點（時間和大小第 1 段量）。
- 多一個第三方工具要顧：Inno Setup 換版本時要改 SHA-256。
- 同一版有兩種裝法，下載頁要多解釋一句。
- **警告不會變少**：沒有簽章的安裝程式，SmartScreen 一樣會警告，開著 Smart App Control 的電腦一樣打不開（`docs/limitations.md`）。
- 使用者自己權限的程式都改得到 `machopo.exe`（已決定的事項第 2 條）。

## 理由和其他做法

| | 為什麼不選 |
| --- | --- |
| **NSIS**（Firefox、Zen、LibreWolf、Tor） | 很接近的第二名，繁中、日文、韓文也都有，還有 cargo-packager 能產生。但是蓋過舊版、移除都要自己寫步驟，腳本比較難維護；那些瀏覽器多半是沿用 Firefox 的 |
| **WiX，做成 MSI**（Servo） | 公司統一派送才需要。最難寫，第 7 版對年收入一萬美元以上的使用者收費。以後有人要，可以另外加 |
| **MSIX**（微軟建議新的程式用的） | 一定要有簽章，我們沒有；Microsoft Store 又規定瀏覽器要用 Chromium 或 Gecko 的引擎 |
| **自己寫**（Chromium 的 `mini_installer`） | 它要處理差異更新、每一版一個資料夾、背景更新，我們還用不到 |
| **不做，只發 zip**（Ladybird） | 「動機」裡的四件事照舊，自動更新也沒有固定的位置可以裝 |

選 Inno Setup：設定檔像填表，捷徑、移除、多國語言、安靜地裝都內建；授權免費，也准許商業使用。從頭自己寫的桌面程式，像 Zed、VS Code、Git for Windows，都用它。完整的比較在 `details.md`。

**之後換得掉**：換成別的工具時，新的安裝程式先安靜地移除舊的再裝。machopo 不知道自己是誰裝的，不用改。真正難改的是裝給誰、裝在哪、識別碼，所以在動手之前就先決定了（「已決定的事項」第 2 條和第 3 條）。

## 先例

| | 工具 | 預設裝給誰 | 移除時的個人資料 |
| --- | --- | --- | --- |
| Chromium | 自己的 `mini_installer` | 目前的使用者；Google Chrome 的下載頁預設是整台電腦 | 有一個「一併刪除」可以勾，預設不勾 |
| Firefox | NSIS | 整台電腦（Program Files） | 留著 |
| WebKit | Windows 上沒有現成的瀏覽器 | | |
| Servo | WiX | 整台電腦 | 沒有查 |
| Zed、VS Code（使用者版） | Inno Setup | 目前的使用者 | 沒有查 |

同時發安裝程式和 zip 照 Servo。

## 已決定的事項

1. **用 Inno Setup 做安裝程式，zip 照舊一起發，先只做 Windows，簽章之後再說**（2027-01-02）。不選 NSIS、WiX、MSIX、自己寫，也不選只發 zip，理由在「理由和其他做法」。代價是沒有簽章的警告照舊，還有多一個第三方工具要顧。
2. **只裝給目前的使用者，放在 `%LOCALAPPDATA%\Programs` 底下，不提供整台電腦的**（2027-01-02）。安裝和更新都不用系統管理員的權限：每天都有新的一版，之後自動更新時也不會每次跳出來問，Chromium、Zed 和 VS Code 的使用者版也是這樣。不選裝在 Program Files（Firefox、Servo）：每次更新都要管理員同意。不選安裝時讓人選（Helium）：兩種都要做、都要測。代價是同一台電腦的每個人要各裝一次，還有使用者自己權限的程式改得到 `machopo.exe`；zip 也是這樣。
3. **名稱、資料夾和識別碼（`AppId`）都是 `Machopo Nightly`**（2027-01-02），照 Firefox Nightly、Chrome Canary 和 Zed Nightly。以後有穩定版時兩種可以並存，現在裝的人繼續用每日版，不會突然被換掉，也看得出裝的是每天更新的試驗版。不選三個都叫 `Machopo`：現在三個平台一致，但是以後要替每日版改名、把已經裝的人搬過去。不選只有資料夾和識別碼用 `Machopo Nightly`：顯示的名稱和資料夾對不上，也看不出是每日版。代價是和 macOS 的 `Machopo.app`、Linux 的 `Machopo` 不一樣。個人資料不受影響，照舊和 zip 的、自己編的共用。
4. **移除時一律留著個人資料**（2027-01-02），移除完說它在哪裡，Firefox 也留著。它和 zip 的、自己編的 machopo 是同一份（RFC 0271 的已決定的事項第 4 條），刪了會連那些的登入狀態一起不見；重裝之後也還是登入的。不選照 Chrome 給一個預設不勾的「一併刪除」：勾了就刪到別份在用的，還要自己做那個畫面。代價是想清乾淨的人要自己刪那個資料夾。

## 待決定

第 1 段要用實測回答的：

- 在安裝的位置，renderer 和 GPU process 的 sandbox 跑不跑得起來。
- Restart Manager 能不能把開著的 machopo 連同它的子 process 關乾淨，個人資料有沒有寫完。

## 之後的可能

- **Windows 的簽章**：Inno Setup 的 `SignTool` 會一起簽安裝程式和移除程式，`machopo.exe` 在做 zip 之前先簽。選好的憑證和要先問的事在 RFC 0271 的「之後的可能」。
- **提示有新的一版**：比對 `nightly-builds` 的 `latest.txt`，按了再到下載頁，三個平台都能用。
- **自動更新**：背景下載新的安裝程式，用我們自己的鑰匙驗過（和 Windows 的簽章是兩回事），machopo 關掉之後安靜地裝。這份先確保它要的三件事：裝得安靜、位置固定、machopo 開著時不硬裝。
- **每一版一個資料夾**（Chrome 的做法），邊開邊裝也不會混到兩版。只有「關掉才更新」不夠用時才需要。
- **設成預設瀏覽器**：要先照 Chrome 的 `ProcessSingleton`，把網址交給已經開著的那個。
- **winget**、給公司用的 MSI、有簽章之後的 MSIX。

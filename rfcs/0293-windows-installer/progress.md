# RFC 0293 的進度：Windows 的安裝程式

開始日期：2027-01-02

## 步驟

| 步驟 | 狀態 | 完成日期 |
| --- | --- | --- |
| 1. 在開發機上裝得起來：`installer.iss`、做安裝程式、安裝程式的 `smoke`；試 sandbox 和 Restart Manager | ✅ 完成 | 2027-01-02 |
| 2. 每天發佈：workflow、Release 的說明、下載頁 | 🚧 2027-01-02 起每天發佈，下載頁也上線了；還沒有人從下載頁裝過 | |
| 3. 不再發 zip（已決定的事項第 5 條） | 🚧 在這台和 CI 上做過、試過，還沒發佈 | |

## 驗收

| 項目 | 怎麼驗證 |
| --- | --- |
| 點兩下、按「安裝」就裝好，從開始功能表打得開 | 第 1 段：人在這台電腦上按一次 |
| 新的一版蓋過舊的，舊版才有的授權檔不見，個人資料沒動 | `dist.py smoke <setup.exe>` |
| 移除之後只剩個人資料 | `dist.py smoke <setup.exe>` |
| 安靜地裝，machopo 開著時失敗、不動到它 | `dist.py smoke <setup.exe>` |
| 裝不起來的那天不發佈 | 第 2 段：workflow 的步驟；`dist_test.py` 看 publish 等的清單 |
| 從下載頁下載、裝起來，說明和看到的警告一樣（瀏覽器的、SmartScreen 的） | 第 2 段：第一次發佈之後人裝一次 |

## 做過的檢查

### 第 1 段（2027-01-02，Windows 11，Radeon RX 7900 XTX）

- **做出來的**：`MACHOPO_NIGHTLY=2027-01-02 MACHOPO_COMMIT=48773b8d` 打包的 zip 61,308,107 bytes，安裝程式 45,591,430 bytes，做一次 23 秒，安靜地裝一次 3 秒。Inno Setup 由 `dist.py` 下載、比對、解開，2 秒，不登記到 Windows。
- **真的裝過**：`dist.py smoke <setup.exe>` 五個步驟都過，跑完資料夾、捷徑和登記都不在。在終端機分頁裡跑，因為開發用的 app 自己的 process 寫的登記只有它自己看得到。
- **sandbox**：從安裝的位置開視窗，看每個 process 的 token：GPU process 和 renderer 都在 AppContainer 裡，integrity 是 untrusted（0x0），Browser 是 medium。
- **Restart Manager**：網頁每 0.1 秒把數字寫進 cookie、localStorage 和 IndexedDB，讓它關，重開後看剩下多少。
  - `CloseApplications=yes`：machopo 0.15 秒內以 0 結束，三種資料都是最後一個數字；但是它把沒有視窗的 renderer 和 GPU process 算成關不掉，安裝取消，回傳 5。
  - `force`：四次都裝成功，三種 process 都以 0 結束，資料都完整。
  - 但是第二次用畫面裝時，「清查與相容性評估服務」也在讀剛換上的 `machopo.exe`，`RmGetList` 說沒有權限，Inno Setup 就跳過那一頁直接裝，刪了 `licenses/` 才停在「存取被拒」。因此改成自己檢查、請人關掉。
- **關掉之後檔案多久才打得開**：剛裝好、跑 1 到 3 秒再關，連續看 4 秒，看到結果的五次裡有一次在 0.45 秒時打不開一下（不到 0.05 秒），所以連續一秒都打不開才算開著。
- **畫面**：用腳本按按鈕並截圖，五種語言的安裝頁、「還開著」、移除完的說明都看過；開著時安裝和移除都停下來、什麼都沒動，關掉之後再按一次就接下去。完成頁的「啟動」沒有按，它會用平常的個人資料。
- **手動**：使用者在這台電腦上照清單試過（按「安裝」、從開始功能表打開、開著時再裝、移除），回報正常。檔案不是下載來的，所以沒有看到 SmartScreen 的警告。
- **測試**：`dist_test.py` 48 個（新的 10 個）。
- **mutation test**：`mutants.toml` 19 個全抓到。`.iss` 另外弄壞五種，做成真的安裝程式跑 `dist.py smoke`，都抓到：開著照裝、開著照移除、不刪舊的授權檔、少一個檔案、沒有捷徑。句子和畫面上的按鈕 `smoke` 看不到（`docs/test-gaps.md`）。
- **沒有跑的**：這一段沒有改 Rust，所以沒有跑 `cargo test`、clippy 和 `cargo fmt`。

### 第 2 段（2027-01-02，Windows 11）

- **workflow**：`nightly-release.yml` 的 Windows 那個 job 多了做和試安裝程式兩步，publish 的清單和說明各多一列。語法用 `yaml` 套件讀過；publish 的兩段指令在本機用假的檔案和假的 `gh` 跑過：檔案齊全時過，少了安裝程式就停。
- **在 CI 上試做**（GitHub Actions 的 run 53257882735，commit `7092000c`，不發佈、不簽章）：三個平台都成功，共 29 分鐘。`windows-2025` 上做安裝程式 31 秒（45,590,905 bytes），試裝 11 秒，五個步驟都過；整個 Windows 的 job 多 42 秒。publish 那個 job 沒有跑，第一次真的發佈時才看得到。
- **下載頁**（`machopo.org` 的 branch `windows-installer`，只有英文）：`npm run build` 過，寬、窄兩種畫面看過截圖。要等第一個有安裝程式的 Release 才能上線。
- **測試**：`dist_test.py` 51 個（新的 3 個：publish 等的清單和順序就是做出來的那些檔案、說明每個平台都有、安裝程式有做也有試）。
- **mutation test**：`mutants.toml` 加到 24 個，全抓到。
- **真的發佈了**（2027-01-02 的 Release，`d7acf7b9`）：安裝程式 45,579,402 bytes，publish 那個 job 也過了。下載頁同一天上線（`machopo.org` 的 `f43a2e7`），五個下載連結都打得開。

### 不再發 zip（2027-01-02，Windows 11）

- **做法**：`package` 直接做安裝程式，`installer` 那個命令拿掉；裝的那些檔案留一份在 `target/dist/installed/`，試裝時和它比對。workflow 的步驟變成三個平台一樣，publish 的清單和說明各少一列。
- **真的做過、裝過**：`package` 編了約 14 分鐘，安裝程式 45,588,954 bytes，裝的 13 個檔案和之前 zip 裡的同名、不多不少。`dist.py smoke` 五個步驟都過。
- **workflow**：用 `yaml` 套件讀過；publish 看檔案齊不齊的那一段在本機用假的檔案跑過，齊全時過，少了安裝程式就停。
- **在 CI 上試做**（GitHub Actions 的 run 53285570273，commit `0269b5d4`，不發佈、不簽章）：Windows 和 Linux 成功。`windows-2025` 上做的安裝程式 45,588,251 bytes，試裝 15 秒，五個步驟都過。macOS 的 job 一步都沒有跑：GitHub 15 分鐘內沒有空的機器，就取消了。它的步驟這次沒有改，所以不等它。
- **下載頁**：`npm run build` 過，寬的畫面看過截圖。
- **測試**：`dist_test.py` 51 個（拿掉 2 個，加 2 個）。`mutants.toml` 27 個，全抓到。
- **沒有跑的**：沒有改 Rust，所以沒有跑 `cargo test`、clippy 和 `cargo fmt`。
